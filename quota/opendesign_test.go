package quota

import (
	"math"
	"reflect"
	"testing"
	"time"
)

const openDesignFixture = `{
  "billingMode": "shared",
  "taskCheck": "ready",
  "schemaVersion": 1,
  "workspaceId": "m47v6ex3o1owgxmuncdn1n9g",
  "workspaceMemberId": "yy1w1a2i2kxuza5fmdj1xl6u",
  "generatedAt": "2026-11-15T06:17:13.128Z",
  "codingPlan": {
    "workspaceId": "m47v6ex3o1owgxmuncdn1n9g",
    "generatedAt": "2026-11-15T06:17:13.098Z",
    "eligible": true,
    "tier": "go",
    "windows": [
      {
        "durationSeconds": 18000,
        "usedCredits": "12580",
        "limitCredits": "50000",
        "remainingCredits": "37420",
        "windowStart": "2026-11-15T01:46:02.000Z",
        "resetsAt": "2026-11-15T06:46:02.000Z"
      },
      {
        "durationSeconds": 604800,
        "usedCredits": "22897",
        "limitCredits": "150000",
        "remainingCredits": "127103",
        "windowStart": "2026-11-14T10:46:02.000Z",
        "resetsAt": "2026-11-21T10:46:02.000Z"
      }
    ]
  }
}`

func TestOpenDesignBillingReadsTheCodingPlanWindows(t *testing.T) {
	now := time.Date(2026, 11, 15, 6, 17, 13, 0, time.UTC)
	observed := time.Date(2026, 11, 15, 6, 17, 13, 128_000_000, time.UTC)
	five, week := time.Date(2026, 11, 15, 6, 46, 2, 0, time.UTC), time.Date(2026, 11, 21, 10, 46, 2, 0, time.UTC)
	got, ok := ParseOpenDesignBilling(openDesignFixture, now)
	if !ok {
		t.Fatal("Open Design fixture rejected")
	}
	wantUsed(t, got, 12580.0/50000*100)
	if got.Plan != "Go" || !got.Reset5h.Equal(five) || !got.ObservedAt.Equal(observed) {
		t.Fatalf("reading = %#v", got)
	}
	wantDetails := []Detail{
		{Label: "5h", Value: "25% used", ResetAt: five},
		{Label: "Week", Value: "15% used", ResetAt: week},
		{Label: "5h credits remaining", Value: "37420"},
		{Label: "Week credits remaining", Value: "127103"},
	}
	if len(got.Windows) != 2 || got.Windows[0].Label != "5h" || got.Windows[1].Label != "week" ||
		math.Abs(got.Windows[0].Used-12580.0/50000*100) > 0.001 ||
		math.Abs(got.Windows[1].Used-22897.0/150000*100) > 0.001 ||
		!reflect.DeepEqual(got.Details, wantDetails) {
		t.Fatalf("windows=%#v details=%#v", got.Windows, got.Details)
	}
	wantDetail := "5h 25% · week 15% · as of " + FormatLocal(now, "d MMM HH:mm") + " · resets " + FormatLocal(five, "HH:mm")
	if got.Detail != wantDetail {
		t.Fatalf("detail = %q, want %q", got.Detail, wantDetail)
	}
}

func TestOpenDesignBillingRejectsAnEmptyOrIneligiblePlan(t *testing.T) {
	now := time.Now().UTC()
	for _, text := range []string{
		`{}`,
		`{"codingPlan":{"eligible":false,"windows":[{"durationSeconds":18000,"usedCredits":"1","limitCredits":"2"}]}}`,
		`{"codingPlan":{"eligible":true,"tier":"go","windows":[]}}`,
		`not json`,
	} {
		if _, ok := ParseOpenDesignBilling(text, now); ok {
			t.Fatalf("accepted %s", text)
		}
	}
}

func TestOpenDesignBillingFallsBackToRemainingCredits(t *testing.T) {
	now := time.Date(2026, 11, 15, 6, 0, 0, 0, time.UTC)
	got, ok := ParseOpenDesignBilling(`{"codingPlan":{"eligible":true,"tier":"go","windows":[{"durationSeconds":604800,"limitCredits":"200","remainingCredits":"50"}]}}`, now)
	want := []Detail{
		{Label: "Week", Value: "75% used"},
		{Label: "Week credits remaining", Value: "50"},
	}
	if !ok || got.Used == nil || *got.Used != 75 || !reflect.DeepEqual(got.Details, want) {
		t.Fatalf("reading = %#v, want details %#v", got, want)
	}
}

func TestOpenDesignBillingDerivesRemainingFromValidCreditPairs(t *testing.T) {
	now := time.Date(2026, 11, 15, 6, 0, 0, 0, time.UTC)
	for _, tc := range []struct {
		used, remaining, want string
	}{
		{"125", "", "75"},
		{"200", "NaN", "0"},
		{"125", "-1", "75"},
	} {
		raw := `{"codingPlan":{"eligible":true,"tier":"go","windows":[{"durationSeconds":604800,"usedCredits":"` + tc.used + `","limitCredits":"200","remainingCredits":"` + tc.remaining + `"}]}}`
		got, ok := ParseOpenDesignBilling(raw, now)
		if !ok || len(got.Details) != 2 ||
			got.Details[1] != (Detail{Label: "Week credits remaining", Value: tc.want}) {
			t.Errorf("details for used=%s remaining=%s: %#v", tc.used, tc.remaining, got.Details)
		}
	}
}
