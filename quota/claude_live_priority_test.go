package quota

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

type claudeTransportFunc func(*http.Request) (*http.Response, error)

func (f claudeTransportFunc) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

func TestClaudePrefersLiveAccountUsageOverFreshSnapshot(t *testing.T) {
	now := time.Date(2026, 11, 17, 12, 0, 0, 0, time.UTC)
	home := t.TempDir()
	t.Setenv("CLAUDE_CONFIG_DIR", home)
	credentials := fmt.Sprintf(`{"claudeAiOauth":{"accessToken":"live-priority-token","expiresAt":%d}}`, now.Add(24*time.Hour).UnixMilli())
	if err := os.WriteFile(filepath.Join(home, ".credentials.json"), []byte(credentials), 0600); err != nil {
		t.Fatal(err)
	}
	if !CaptureClaudeSnapshot(snapshotInput("session", 20, now.Add(time.Hour).Unix(), now.Add(48*time.Hour).Unix(), "1"), now) {
		t.Fatal("snapshot not stored")
	}
	ResetBackoff()
	t.Cleanup(ResetBackoff)
	oldTransport := http.DefaultTransport
	http.DefaultTransport = claudeTransportFunc(func(r *http.Request) (*http.Response, error) {
		body := fmt.Sprintf(`{"five_hour":{"utilization":70,"resets_at":%q},"seven_day":{"utilization":30,"resets_at":%q},"limits":[{"kind":"weekly_scoped","percent":42,"resets_at":%q,"scope":{"model":{"display_name":"Fable"}}}],"cedar_ember":{"eligible":true,"grants":[{"resets_left":1,"usable_now":true,"paused":false,"type":"weekly","ends_at":%q}]}}`,
			now.Add(time.Hour).Format(time.RFC3339), now.Add(48*time.Hour).Format(time.RFC3339), now.Add(48*time.Hour).Format(time.RFC3339), now.Add(72*time.Hour).Format(time.RFC3339))
		return &http.Response{StatusCode: 200, Header: make(http.Header), Body: io.NopCloser(strings.NewReader(body)), Request: r}, nil
	})
	t.Cleanup(func() { http.DefaultTransport = oldTransport })

	got := Claude(now.Add(time.Minute))
	if got.Used == nil || *got.Used != 70 {
		t.Fatalf("live usage not preferred: %#v", got)
	}
	if len(got.Details) < 3 || got.Details[2].Label != "Weekly · Fable" || got.ResetCredits == nil || len(got.ResetCredits.Grants) != 1 {
		t.Fatalf("live account metrics missing: %#v", got)
	}
}

func TestClaudeCachedUsageExplainsUnavailableResets(t *testing.T) {
	now := time.Date(2026, 11, 17, 12, 0, 0, 0, time.UTC)
	home := t.TempDir()
	t.Setenv("CLAUDE_CONFIG_DIR", home)
	credentials := fmt.Sprintf(`{"claudeAiOauth":{"accessToken":"expired-token","expiresAt":%d}}`, now.Add(-time.Minute).UnixMilli())
	if err := os.WriteFile(filepath.Join(home, ".credentials.json"), []byte(credentials), 0600); err != nil {
		t.Fatal(err)
	}
	config := fmt.Sprintf(`{"oauthAccount":{"accountUuid":"same-account"},"cachedUsageUtilization":{"accountUuid":"same-account","fetchedAtMs":%d,"utilization":{"five_hour":{"utilization":62,"resets_at":%q},"seven_day":{"utilization":51,"resets_at":%q},"cedar_ember":null}}}`,
		now.Add(-time.Hour).UnixMilli(), now.Add(time.Hour).Format(time.RFC3339), now.Add(48*time.Hour).Format(time.RFC3339))
	if err := os.WriteFile(filepath.Join(home, ".claude.json"), []byte(config), 0600); err != nil {
		t.Fatal(err)
	}
	got := Claude(now)
	if !got.OK() || *got.Used != 62 || got.ResetCredits == nil || got.ResetCredits.Status != ResetCreditsUnavailable || len(got.ResetCredits.Grants) != 0 {
		t.Fatalf("cached reading should keep usage without inventing resets: %#v", got)
	}
	encoded, err := json.Marshal(got.ResetCredits)
	if err != nil || !strings.Contains(string(encoded), "sign-in has expired") {
		t.Fatalf("reset unavailability must explain the expired sign-in: %s, %v", encoded, err)
	}
}

func TestClaudeReadsUsageAndBankedResetFromOneResponse(t *testing.T) {
	now := time.Date(2026, 11, 17, 12, 0, 0, 0, time.UTC)
	home := t.TempDir()
	t.Setenv("CLAUDE_CONFIG_DIR", home)
	credentials := fmt.Sprintf(`{"claudeAiOauth":{"accessToken":"combined-usage-token","expiresAt":%d}}`, now.Add(24*time.Hour).UnixMilli())
	if err := os.WriteFile(filepath.Join(home, ".credentials.json"), []byte(credentials), 0600); err != nil {
		t.Fatal(err)
	}
	ResetBackoff()
	t.Cleanup(ResetBackoff)
	oldTransport := http.DefaultTransport
	t.Cleanup(func() { http.DefaultTransport = oldTransport })
	requests := 0
	requestURL, userAgent, authorization := "", "", ""
	resetEnds := now.Add(72 * time.Hour)
	http.DefaultTransport = claudeTransportFunc(func(r *http.Request) (*http.Response, error) {
		requests++
		requestURL, userAgent, authorization = r.URL.String(), r.Header.Get("User-Agent"), r.Header.Get("Authorization")
		status := http.StatusTooManyRequests
		body := `{}`
		if r.URL.Query().Get("cedar_ember") == "1" &&
			userAgent == claudeResetUserAgent &&
			authorization == "Bearer combined-usage-token" {
			status = http.StatusOK
			body = fmt.Sprintf(`{"five_hour":{"utilization":43,"resets_at":%q},"seven_day":{"utilization":30,"resets_at":%q},"cedar_ember":{"eligible":true,"grants":[{"resets_left":1,"usable_now":true,"paused":false,"type":"full","ends_at":%q,"clears":["seven_day_overage_included"]}]}}`,
				now.Add(time.Hour).Format(time.RFC3339), now.Add(48*time.Hour).Format(time.RFC3339), resetEnds.Format(time.RFC3339))
		}
		return &http.Response{StatusCode: status, Header: make(http.Header), Body: io.NopCloser(strings.NewReader(body)), Request: r}, nil
	})

	got := Claude(now)
	if got.Used == nil || *got.Used != 43 || got.ResetCredits == nil ||
		got.ResetCredits.Status != ResetCreditsAvailable || len(got.ResetCredits.Grants) != 1 {
		t.Fatalf("combined usage and reset missing: %#v", got)
	}
	grant := got.ResetCredits.Grants[0]
	if grant.Kind != ResetCreditFull || grant.Count != 1 || !grant.ExpiresAt.Equal(resetEnds) {
		t.Fatalf("combined grant = %#v; want full, count 1, expiry %s", grant, resetEnds)
	}
	if len(got.Details) != 3 || got.Details[2].Label != "Banked resets" || got.Details[2].Value != "1 available" {
		t.Fatalf("banked reset detail = %#v", got.Details)
	}
	if requests != 1 {
		t.Fatalf("requests = %d; want one combined usage request", requests)
	}
	if requestURL != ClaudeURL+"?cedar_ember=1" ||
		userAgent != claudeResetUserAgent ||
		authorization != "Bearer combined-usage-token" {
		t.Fatal("unexpected combined Claude request URL or headers")
	}
}

func TestClaudeLiveResetCreditsFollowAuthenticatedAccount(t *testing.T) {
	now := time.Date(2026, 11, 17, 12, 0, 0, 0, time.UTC)
	home := t.TempDir()
	t.Setenv("CLAUDE_CONFIG_DIR", home)
	credentialPath := filepath.Join(home, ".credentials.json")
	writeCredentials := func(token string) {
		t.Helper()
		credentials := fmt.Sprintf(`{"claudeAiOauth":{"accessToken":%q,"expiresAt":%d}}`, token, now.Add(24*time.Hour).UnixMilli())
		if err := os.WriteFile(credentialPath, []byte(credentials), 0600); err != nil {
			t.Fatal(err)
		}
	}
	writeCredentials("account-a")
	ResetBackoff()
	t.Cleanup(ResetBackoff)
	oldTransport := http.DefaultTransport
	t.Cleanup(func() { http.DefaultTransport = oldTransport })
	requests := 0
	http.DefaultTransport = claudeTransportFunc(func(r *http.Request) (*http.Response, error) {
		requests++
		status := http.StatusTooManyRequests
		body := `{}`
		if r.URL.Query().Get("cedar_ember") == "1" && r.Header.Get("User-Agent") == claudeResetUserAgent {
			var used, resets int
			switch r.Header.Get("Authorization") {
			case "Bearer account-a":
				used, resets, status = 21, 1, http.StatusOK
			case "Bearer account-b":
				used, resets, status = 73, 2, http.StatusOK
			}
			if status == http.StatusOK {
				body = fmt.Sprintf(`{"five_hour":{"utilization":%d},"cedar_ember":{"eligible":true,"grants":[{"resets_left":%d,"usable_now":true,"paused":false,"type":"weekly","ends_at":%q}]}}`,
					used, resets, now.Add(72*time.Hour).Format(time.RFC3339))
			}
		}
		return &http.Response{StatusCode: status, Header: make(http.Header), Body: io.NopCloser(strings.NewReader(body)), Request: r}, nil
	})

	accountA := Claude(now)
	writeCredentials("account-b")
	accountB := Claude(now.Add(time.Minute))
	if accountA.Used == nil || *accountA.Used != 21 || accountA.ResetCredits == nil ||
		len(accountA.ResetCredits.Grants) != 1 || accountA.ResetCredits.Grants[0].Count != 1 {
		t.Fatalf("account A reading = %#v", accountA)
	}
	if accountB.Used == nil || *accountB.Used != 73 || accountB.ResetCredits == nil ||
		len(accountB.ResetCredits.Grants) != 1 || accountB.ResetCredits.Grants[0].Count != 2 {
		t.Fatalf("account B reading = %#v", accountB)
	}
	if requests != 2 {
		t.Fatalf("requests = %d; want one per authenticated account", requests)
	}
}
