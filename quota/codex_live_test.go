package quota

import (
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"testing"
	"time"
)

// codexUsageFixture is the shape /backend-api/wham/usage returns to Codex 0.169.
const codexUsageFixture = `{
  "plan_type": "plus",
  "rate_limit": {
    "allowed": false,
    "limit_reached": true,
    "primary_window": {
      "used_percent": 32,
      "limit_window_seconds": 18000,
      "reset_after_seconds": 7455,
      "reset_at": 1794713208
    },
    "secondary_window": {
      "used_percent": 100,
      "limit_window_seconds": 604800,
      "reset_after_seconds": 314873,
      "reset_at": 1795020626
    }
  },
  "credits": {"has_credits": true, "balance": "4535.5279392500"}
}`

func TestParseCodexUsageUsesTheLiveWindows(t *testing.T) {
	now := time.Date(2026, 11, 15, 1, 30, 0, 0, time.UTC)
	five, week := time.Unix(1794713208, 0).UTC(), time.Unix(1795020626, 0).UTC()
	got, ok := ParseCodexUsage(codexUsageFixture, now)
	if !ok {
		t.Fatal("live usage fixture rejected")
	}
	if got.Used == nil || *got.Used != 100 || !got.Reset5h.Equal(five) || !got.ObservedAt.Equal(now) {
		t.Fatalf("reading = %#v", got)
	}
	wantWindows := []Window{{Label: "5h", Used: 32}, {Label: "week", Used: 100}}
	wantDetails := []Detail{
		{Label: "5h", Value: "32% used", ResetAt: five},
		{Label: "Week", Value: "100% used", ResetAt: week},
		{Label: "Credits", Value: "4535.5279392500"},
	}
	if !reflect.DeepEqual(got.Windows, wantWindows) || !reflect.DeepEqual(got.Details, wantDetails) {
		t.Fatalf("windows=%#v details=%#v", got.Windows, got.Details)
	}
	if _, bad := ParseCodexUsage(`{"plan_type":"plus"}`, now); bad {
		t.Fatal("a response without rate_limit was accepted")
	}
}

func TestParseCodexResetCreditsReadsTheAvailableCount(t *testing.T) {
	got, ok := ParseCodexResetCredits(`{"credits":[{"status":"available"},{"status":"redeemed"}],"available_count":3}`)
	if !ok || got != 3 {
		t.Fatalf("reset credits = %d, %v", got, ok)
	}
	if _, ok := ParseCodexResetCredits(`{"credits":[]}`); ok {
		t.Fatal("accepted reset credits without an available count")
	}
}

func TestCodexAtAddsBankedResets(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/rate-limit-reset-credits" {
			_, _ = w.Write([]byte(`{"available_count":3}`))
			return
		}
		_, _ = w.Write([]byte(codexUsageFixture))
	}))
	defer srv.Close()

	home := t.TempDir()
	if err := os.WriteFile(filepath.Join(home, "auth.json"), []byte(`{"tokens":{"access_token":"test-token"}}`), 0600); err != nil {
		t.Fatal(err)
	}
	got := CodexAt(home, srv.URL, time.Date(2026, 11, 15, 1, 30, 0, 0, time.UTC))
	if len(got.Details) != 4 || got.Details[3].Label != "Banked resets" || got.Details[3].Value != "3 available" {
		t.Fatalf("details = %#v", got.Details)
	}
	if got.ResetCredits == nil || got.ResetCredits.Status != ResetCreditsAvailable ||
		len(got.ResetCredits.Grants) != 1 || got.ResetCredits.Grants[0].Kind != ResetCreditUnknown ||
		got.ResetCredits.Grants[0].Count != 3 {
		t.Fatalf("reset credits = %#v", got.ResetCredits)
	}
}

func TestParseCodexUsageOmitsCreditsWhenTheAccountHasNone(t *testing.T) {
	now := time.Date(2026, 11, 15, 1, 30, 0, 0, time.UTC)
	got, ok := ParseCodexUsage(`{"rate_limit":{"primary_window":{"used_percent":1,"limit_window_seconds":18000},"secondary_window":{"used_percent":2,"limit_window_seconds":604800}},"credits":{"has_credits":false,"balance":"100"}}`, now)
	if !ok {
		t.Fatal("usage without credits was rejected")
	}
	if len(got.Details) != 2 {
		t.Fatalf("details = %#v", got.Details)
	}
}

func TestParseCodexUsageKeepsOnlyValidCreditBalances(t *testing.T) {
	now := time.Date(2026, 11, 15, 1, 30, 0, 0, time.UTC)
	for _, tc := range []struct {
		balance, want string
	}{
		{`"0"`, "0"},
		{`"-0"`, "0"},
		{`"-1"`, ""},
		{`"NaN"`, ""},
		{`"Inf"`, ""},
	} {
		raw := `{"rate_limit":{"primary_window":{"used_percent":1}},"credits":{"has_credits":true,"balance":` + tc.balance + `}}`
		got, ok := ParseCodexUsage(raw, now)
		if !ok {
			t.Fatalf("credit balance %s rejected the usage windows", tc.balance)
		}
		if tc.want == "" {
			if len(got.Details) != 1 {
				t.Errorf("balance %s produced details %#v", tc.balance, got.Details)
			}
			continue
		}
		if len(got.Details) != 2 || got.Details[1] != (Detail{Label: "Credits", Value: tc.want}) {
			t.Errorf("balance %s produced details %#v", tc.balance, got.Details)
		}
	}
}

func TestCodexAtPrefersLiveUsage(t *testing.T) {
	var auth, account string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		auth, account = r.Header.Get("Authorization"), r.Header.Get("chatgpt-account-id")
		_, _ = w.Write([]byte(codexUsageFixture))
	}))
	defer srv.Close()

	home := t.TempDir()
	if err := os.WriteFile(filepath.Join(home, "auth.json"), []byte(`{"auth_mode":"chatgpt","tokens":{"access_token":"test-token","account_id":"acct-1"}}`), 0600); err != nil {
		t.Fatal(err)
	}
	now := time.Date(2026, 11, 15, 1, 30, 0, 0, time.UTC)
	got := CodexAt(home, srv.URL, now)
	if got.Used == nil || *got.Used != 100 || auth != "Bearer test-token" || account != "acct-1" {
		t.Fatalf("reading=%#v auth=%q account=%q", got, auth, account)
	}
}

func TestCodexAtFallsBackToRolloutWhenLiveFails(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Error(w, "no", http.StatusServiceUnavailable)
	}))
	defer srv.Close()

	home := t.TempDir()
	if err := os.WriteFile(filepath.Join(home, "auth.json"), []byte(`{"tokens":{"access_token":"test-token"}}`), 0600); err != nil {
		t.Fatal(err)
	}
	dir := filepath.Join(home, "sessions")
	if err := os.MkdirAll(dir, 0755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "rollout-test.jsonl"), []byte(tailAccepted(41)+"\n"), 0600); err != nil {
		t.Fatal(err)
	}
	got := CodexAt(home, srv.URL, tailNow)
	if got.Used == nil || *got.Used != 41 {
		t.Fatalf("fallback reading = %#v", got)
	}
}
