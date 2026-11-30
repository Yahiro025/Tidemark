package quota

import (
	"fmt"
	"testing"
	"time"
)

func TestParseClaudeResetGrantsCountsOnlyAvailableGrants(t *testing.T) {
	now := time.Date(2026, 11, 16, 12, 0, 0, 0, time.UTC)
	body := `{"cedar_ember":{"eligible":true,"grants":[
		{"resets_left":2,"usable_now":true,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-12-15T00:00:00Z","paused":false},
		{"resets_left":1,"usable_now":true,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-12-15T00:00:00Z","paused":true},
		{"resets_left":1,"usable_now":true,"starts_at":"2026-10-01T00:00:00Z","ends_at":"2026-11-01T00:00:00Z"},
		{"resets_left":1,"usable_now":true,"starts_at":"2026-12-01T00:00:00Z","ends_at":"2026-12-15T00:00:00Z"}
	]}}`
	if got, ok := ParseClaudeResetGrants(body, now); !ok || got != 2 {
		t.Fatalf("grants = %d, %v; want 2 available", got, ok)
	}
}

func TestParseClaudeResetGrantsRejectsIneligibleOrMissingBlock(t *testing.T) {
	now := time.Now()
	for _, body := range []string{
		`{}`,
		`{"cedar_ember":{"eligible":false,"grants":[]}}`,
		`{"cedar_ember":{"eligible":true,"grants":"bad"}}`,
	} {
		if _, ok := ParseClaudeResetGrants(body, now); ok {
			t.Fatalf("accepted %s", body)
		}
	}
}

func TestParseClaudeResetCreditsKeepsKindsAndExpiryPerGrant(t *testing.T) {
	now := time.Date(2026, 11, 16, 12, 0, 0, 0, time.UTC)
	body := `{"cedar_ember":{"eligible":true,"grants":[
		{"resets_left":2,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-17T00:00:00Z","usable_now":true,"type":"session"},
		{"resets_left":1,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-18T00:00:00Z","usable_now":true,"type":"weekly"},
		{"resets_left":3,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-20T00:00:00Z","usable_now":true,"type":"weekly"},
		{"resets_left":1,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-17T00:00:00Z","usable_now":true,"gives_back_weekly":true,"type":"weekly"},
		{"resets_left":4,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-19T00:00:00Z","usable_now":true,"clears":["seven_day"]},
		{"resets_left":5,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-19T00:00:00Z","usable_now":true,"type":"future-kind"},
		{"resets_left":6,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-19T00:00:00Z","usable_now":true,"clears":["five_hour","seven_day"]},
		{"resets_left":7,"usable_now":true,"type":"full"}
	]}}`

	got := ParseClaudeResetCredits(body, now)
	if got.Status != ResetCreditsAvailable || len(got.Grants) != 8 {
		t.Fatalf("credits = %#v", got)
	}
	wantKinds := []ResetCreditKind{
		ResetCreditSession, ResetCreditWeekly, ResetCreditWeekly, ResetCreditUnknown,
		ResetCreditWeekly, ResetCreditUnknown, ResetCreditFull, ResetCreditFull,
	}
	wantCounts := []int{2, 1, 3, 1, 4, 5, 6, 7}
	for i, grant := range got.Grants {
		if grant.Kind != wantKinds[i] || grant.Count != wantCounts[i] {
			t.Errorf("grant %d = %#v", i, grant)
		}
	}
	if !got.Grants[1].ExpiresAt.Before(got.Grants[2].ExpiresAt) || !got.Grants[7].ExpiresAt.IsZero() {
		t.Fatalf("expiry values = %#v", got.Grants)
	}
}

func TestParseClaudeResetCreditsExcludesUnusableGrants(t *testing.T) {
	now := time.Date(2026, 11, 16, 12, 0, 0, 0, time.UTC)
	body := `{"cedar_ember":{"eligible":true,"grants":[
		{"resets_left":1,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-18T00:00:00Z","paused":true,"usable_now":true},
		{"resets_left":1,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-18T00:00:00Z","usable_now":false},
		{"resets_left":1,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-16T11:00:00Z","usable_now":true},
		{"resets_left":1,"starts_at":"2026-11-17T00:00:00Z","ends_at":"2026-11-18T00:00:00Z","usable_now":true},
		{"resets_left":0,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-18T00:00:00Z","usable_now":true}
	]}}`
	got := ParseClaudeResetCredits(body, now)
	if got.Status != ResetCreditsAvailable || len(got.Grants) != 0 {
		t.Fatalf("credits = %#v; want available with no grants", got)
	}
}

func TestParseClaudeResetCreditsKeepsUnsupportedAndUnknownShapesDistinct(t *testing.T) {
	now := time.Date(2026, 11, 16, 12, 0, 0, 0, time.UTC)
	tests := []struct {
		name, body string
		want       ResetCreditStatus
	}{
		{"ineligible", `{"cedar_ember":{"eligible":false}}`, ResetCreditsUnsupported},
		{"missing eligibility", `{"cedar_ember":{"grants":[]}}`, ResetCreditsUnavailable},
		{"missing grants", `{"cedar_ember":{"eligible":true}}`, ResetCreditsUnavailable},
		{"changed grants shape", `{"cedar_ember":{"eligible":true,"grants":"changed"}}`, ResetCreditsUnavailable},
		{"fractional count", `{"cedar_ember":{"eligible":true,"grants":[{"resets_left":1.5,"usable_now":true,"ends_at":"2026-11-18T00:00:00Z"}]}}`, ResetCreditsUnavailable},
		{"negative count", `{"cedar_ember":{"eligible":true,"grants":[{"resets_left":-1,"usable_now":true,"ends_at":"2026-11-18T00:00:00Z"}]}}`, ResetCreditsUnavailable},
		{"invalid time", `{"cedar_ember":{"eligible":true,"grants":[{"resets_left":1,"usable_now":true,"ends_at":"not a time"}]}}`, ResetCreditsUnavailable},
		{"missing usable flag", `{"cedar_ember":{"eligible":true,"grants":[{"resets_left":1,"ends_at":"2026-11-18T00:00:00Z"}]}}`, ResetCreditsUnavailable},
		{"inverted interval", `{"cedar_ember":{"eligible":true,"grants":[{"resets_left":1,"starts_at":"2026-11-15T00:00:00Z","ends_at":"2026-11-14T00:00:00Z","usable_now":true}]}}`, ResetCreditsUnavailable},
		{"missing cedar", `{}`, ResetCreditsUnavailable},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			if got := ParseClaudeResetCredits(tc.body, now); got.Status != tc.want {
				t.Fatalf("status = %q; want %q (%#v)", got.Status, tc.want, got)
			}
		})
	}
}

func TestClaudeResetObservationDoesNotRequireUsageWindows(t *testing.T) {
	now := time.Date(2026, 11, 16, 12, 0, 0, 0, time.UTC)
	usage, credits := parseClaudeUsageAndReset(`{"cedar_ember":{"eligible":true,"grants":[{"resets_left":1,"usable_now":true,"type":"weekly"}]}}`, nil, now)
	if usage.OK() || credits.Status != ResetCreditsAvailable || len(credits.Grants) != 1 || credits.Grants[0].Count != 1 {
		t.Fatalf("reset observation lost when usage was unavailable: usage=%#v, credits=%#v", usage, credits)
	}
}

func TestClaudeSnapshotDoesNotReceiveAccountScopedResetCredits(t *testing.T) {
	now := time.Date(2026, 11, 16, 12, 0, 0, 0, time.UTC)
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	if !CaptureClaudeSnapshot(snapshotInput("session", 20, now.Add(time.Hour).Unix(), now.Add(48*time.Hour).Unix(), "1"), now) {
		t.Fatal("snapshot not stored")
	}
	got := Claude(now.Add(time.Minute))
	if !got.OK() || got.ResetCredits == nil || got.ResetCredits.Status != ResetCreditsUnavailable {
		t.Fatalf("snapshot reading reset credits = %#v", got.ResetCredits)
	}
}

func TestParseClaudeUsageAddsOnlyNamedWeeklyFableLimit(t *testing.T) {
	now := time.Date(2026, 11, 16, 12, 0, 0, 0, time.UTC)
	reset := now.Add(72 * time.Hour)
	body := fmt.Sprintf(`{"five_hour":{"utilization":5,"resets_at":%q},"seven_day":{"utilization":8,"resets_at":%q},"limits":[{"kind":"weekly_scoped","group":"weekly","percent":57,"resets_at":%q,"scope":{"model":{"id":null,"display_name":"Fable"}}}]}`,
		now.Add(time.Hour).Format(time.RFC3339), reset.Format(time.RFC3339), reset.Format(time.RFC3339))
	got := ParseClaudeUsage(body, nil, now)
	if len(got.Groups) != 0 || len(got.Windows) != 2 || got.Windows[1].Used != 8 ||
		len(got.Details) != 3 || got.Details[2].Label != "Weekly · Fable" || !got.Details[2].ResetAt.Equal(reset) {
		t.Fatalf("usage = %#v", got)
	}
	withoutReset := `{"five_hour":{"utilization":5},"limits":[{"kind":"weekly_scoped","percent":57,"scope":{"model":{"display_name":"Fable"}}}]}`
	got = ParseClaudeUsage(withoutReset, nil, now)
	if len(got.Details) != 2 || got.Details[1].Label != "Weekly · Fable" || !got.Details[1].ResetAt.IsZero() {
		t.Fatalf("Fable usage without reset = %#v", got)
	}

	modelScopedOnly := fmt.Sprintf(`{"five_hour":{"utilization":5,"resets_at":%q},"seven_day":{"utilization":8,"resets_at":%q},"rate_limits":{"model_scoped":[{"display_name":"Fable","utilization":57,"resets_at":%q}]}}`,
		now.Add(time.Hour).Format(time.RFC3339), reset.Format(time.RFC3339), reset.Format(time.RFC3339))
	if got := ParseClaudeUsage(modelScopedOnly, nil, now); len(got.Groups) != 0 {
		t.Fatalf("unverified model_scoped shape accepted: %#v", got.Groups)
	}
}
