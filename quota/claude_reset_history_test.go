package quota

import (
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"agent-quota/internal/core"
)

func TestClaudeResetHistorySurvivesUnavailableLiveUsageWithoutCrossingAccounts(t *testing.T) {
	now := time.Date(2026, 11, 17, 12, 0, 0, 0, time.UTC)
	home := t.TempDir()
	t.Setenv("CLAUDE_CONFIG_DIR", home)
	data := filepath.Join(core.Support(), "claude-reset-history", claudeHash(claudeScope()))
	writeCredentials := func(token string, expiry time.Time) {
		t.Helper()
		data := fmt.Sprintf(`{"claudeAiOauth":{"accessToken":%q,"expiresAt":%d}}`, token, expiry.UnixMilli())
		if err := os.WriteFile(filepath.Join(home, ".credentials.json"), []byte(data), 0600); err != nil {
			t.Fatal(err)
		}
	}
	writeCredentials("account-a-private-token", now.Add(time.Hour))
	ResetBackoff()
	t.Cleanup(ResetBackoff)
	original := http.DefaultTransport
	t.Cleanup(func() { http.DefaultTransport = original })
	calls := 0
	http.DefaultTransport = claudeTransportFunc(func(r *http.Request) (*http.Response, error) {
		calls++
		status, body := http.StatusTooManyRequests, `{}`
		if calls == 1 {
			status = http.StatusOK
			body = fmt.Sprintf(`{"five_hour":{"utilization":62,"resets_at":%q},"seven_day":{"utilization":51,"resets_at":%q},"cedar_ember":{"eligible":true,"grants":[{"resets_left":1,"usable_now":true,"type":"weekly","ends_at":%q}]}}`,
				now.Add(time.Hour).Format(time.RFC3339), now.Add(48*time.Hour).Format(time.RFC3339), now.Add(24*time.Hour).Format(time.RFC3339))
		}
		return &http.Response{StatusCode: status, Header: make(http.Header), Body: io.NopCloser(strings.NewReader(body)), Request: r}, nil
	})
	first := Claude(now)
	if !first.OK() || first.ResetCredits == nil || first.ResetCredits.Status != ResetCreditsAvailable || len(first.ResetCredits.Grants) != 1 {
		t.Fatalf("live account A grant missing: %#v", first)
	}
	if !CaptureClaudeSnapshot(snapshotInput("unverified-session", 99, now.Add(time.Hour).Unix(), now.Add(48*time.Hour).Unix(), "1"), now.Add(2*time.Minute)) {
		t.Fatal("status-line snapshot was not captured")
	}
	writeCredentials("account-a-private-token", now.Add(-time.Minute))
	lastKnown := Claude(now.Add(6 * time.Minute))
	if !lastKnown.OK() || *lastKnown.Used != 62 || lastKnown.ResetCredits == nil || string(lastKnown.ResetCredits.Status) != "stale" ||
		len(lastKnown.ResetCredits.Grants) != 1 || lastKnown.ResetCredits.Grants[0].Count != 1 {
		t.Fatalf("expired token should retain its last verified reset as stale: %#v", lastKnown)
	}
	if !lastKnown.ObservedAt.Equal(now) {
		t.Fatalf("cached observation time = %v, want %v", lastKnown.ObservedAt, now)
	}
	writeCredentials("account-b-private-token", now.Add(time.Hour))
	other := Claude(now.Add(7 * time.Minute))
	if other.ResetCredits != nil && len(other.ResetCredits.Grants) != 0 {
		t.Fatalf("account B received account A reset: %#v", other.ResetCredits)
	}
	if err := filepath.WalkDir(data, func(path string, entry os.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		contents, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		if strings.Contains(string(contents), "account-a-private-token") || strings.Contains(string(contents), "account-b-private-token") {
			t.Fatalf("credential persisted in %s", path)
		}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
}

func TestClaudeDiscardsResponseIfCredentialsChangeDuringRequest(t *testing.T) {
	now := time.Date(2026, 11, 17, 12, 0, 0, 0, time.UTC)
	home := t.TempDir()
	t.Setenv("CLAUDE_CONFIG_DIR", home)
	writeCredentials := func(token string) {
		t.Helper()
		data := fmt.Sprintf(`{"claudeAiOauth":{"accessToken":%q,"expiresAt":%d}}`, token, now.Add(time.Hour).UnixMilli())
		if err := os.WriteFile(filepath.Join(home, ".credentials.json"), []byte(data), 0600); err != nil {
			t.Fatal(err)
		}
	}
	writeCredentials("account-a-private-token")
	ResetBackoff()
	t.Cleanup(ResetBackoff)
	original := http.DefaultTransport
	t.Cleanup(func() { http.DefaultTransport = original })
	http.DefaultTransport = claudeTransportFunc(func(r *http.Request) (*http.Response, error) {
		writeCredentials("account-b-private-token")
		body := `{"five_hour":{"utilization":62},"cedar_ember":{"eligible":true,"grants":[{"resets_left":1,"usable_now":true,"type":"weekly"}]}}`
		return &http.Response{StatusCode: http.StatusOK, Header: make(http.Header), Body: io.NopCloser(strings.NewReader(body)), Request: r}, nil
	})
	got := Claude(now)
	if got.ResetCredits != nil && len(got.ResetCredits.Grants) != 0 {
		t.Fatalf("previous account's reset appeared after credentials changed: %#v", got.ResetCredits)
	}
}

func TestClaudeHistorySurvivesMalformedDataButVerifiedZeroSupersedesIt(t *testing.T) {
	now := time.Date(2026, 11, 17, 12, 0, 0, 0, time.UTC)
	home := t.TempDir()
	t.Setenv("CLAUDE_CONFIG_DIR", home)
	credentials := fmt.Sprintf(`{"claudeAiOauth":{"accessToken":"account-token","expiresAt":%d}}`, now.Add(time.Hour).UnixMilli())
	if err := os.WriteFile(filepath.Join(home, ".credentials.json"), []byte(credentials), 0600); err != nil {
		t.Fatal(err)
	}
	ResetBackoff()
	t.Cleanup(ResetBackoff)
	original := http.DefaultTransport
	t.Cleanup(func() { http.DefaultTransport = original })
	calls := 0
	http.DefaultTransport = claudeTransportFunc(func(r *http.Request) (*http.Response, error) {
		calls++
		status, body := http.StatusOK, `{}`
		switch calls {
		case 1:
			body = `{"five_hour":{"utilization":62},"cedar_ember":{"eligible":true,"grants":[{"resets_left":1,"usable_now":true,"type":"weekly"}]}}`
		case 2:
			body = `{"five_hour":{"utilization":30},"cedar_ember":{"eligible":true,"grants":[{"resets_left":1.5,"usable_now":true}]}}`
		case 3:
			body = `{"five_hour":{"utilization":20},"cedar_ember":{"eligible":true,"grants":[]}}`
		default:
			status = http.StatusTooManyRequests
		}
		return &http.Response{StatusCode: status, Header: make(http.Header), Body: io.NopCloser(strings.NewReader(body)), Request: r}, nil
	})
	_ = Claude(now)
	malformed := Claude(now.Add(time.Minute))
	if !malformed.OK() || *malformed.Used != 30 || malformed.ResetCredits == nil ||
		malformed.ResetCredits.Status != ResetCreditsStale || len(malformed.ResetCredits.Grants) != 1 ||
		!malformed.ResetCredits.ObservedAt.Equal(now) {
		t.Fatalf("malformed response erased the last verified grant: %#v", malformed)
	}
	zero := Claude(now.Add(2 * time.Minute))
	if zero.ResetCredits == nil || zero.ResetCredits.Status != ResetCreditsAvailable || len(zero.ResetCredits.Grants) != 0 {
		t.Fatalf("verified zero was not retained: %#v", zero.ResetCredits)
	}
	offline := Claude(now.Add(3 * time.Minute))
	if offline.ResetCredits == nil || offline.ResetCredits.Status != ResetCreditsStale || len(offline.ResetCredits.Grants) != 0 ||
		!offline.ResetCredits.ObservedAt.Equal(now.Add(2*time.Minute)) {
		t.Fatalf("old grant returned after verified zero: %#v", offline.ResetCredits)
	}
}
