package quota

import (
	"fmt"
	"strings"
	"testing"
	"time"
)

// opencodePayload builds the shape `opencode api GET /api/experimental/usage/limits`
// answers: the workspace name and the Go plan's three windows.
func opencodePayload(plan string, rolling, weekly, monthly string) string {
	return fmt.Sprintf(`{
  "location": {"region": "eu"},
  "data": {
    "workspace": {"id": "ws_1", "name": %q, "usageURL": "https://opencode.ai/usage"},
    "go": {"rolling": %s, "weekly": %s, "monthly": %s}
  },
  "budgets": []
}`, plan, rolling, weekly, monthly)
}

func windowJSON(percent float64, limited bool, reset time.Time) string {
	return fmt.Sprintf(`{"percent": %v, "limited": %t, "resetsAt": %d}`, percent, limited, reset.UnixMilli())
}

func TestParseOpenCodeUsageReportsEveryWindow(t *testing.T) {
	now := time.Date(2026, 11, 19, 12, 0, 0, 0, time.Local)
	rollingReset := now.Add(2 * time.Hour)
	weeklyReset := now.Add(3 * 24 * time.Hour)
	r := ParseOpenCodeUsage(opencodePayload("Bennett Workspace",
		windowJSON(42.5, false, rollingReset),
		windowJSON(61, false, weeklyReset),
		windowJSON(30, false, now.Add(20*24*time.Hour)),
	), now)
	if !r.OK() {
		t.Fatalf("not OK: %q", r.Detail)
	}
	if got := *r.Used; got != 61 {
		t.Fatalf("used=%v, want ring max 61", got)
	}
	if r.Plan != "Bennett Workspace" {
		t.Fatalf("plan=%q", r.Plan)
	}
	if !r.Reset5h.Equal(rollingReset) {
		t.Fatalf("Reset5h=%v, want the rolling reset %v", r.Reset5h, rollingReset)
	}
	want := "Bennett Workspace · 5h 43% · week 61% · month 30% · resets 22 Nov 12:00"
	if r.Detail != want {
		t.Fatalf("detail=%q, want %q", r.Detail, want)
	}
	if len(r.Details) != 3 {
		t.Fatalf("details=%d, want 3", len(r.Details))
	}
	if r.Details[0].Label != "5h" || r.Details[0].Value != "43% used" || !r.Details[0].ResetAt.Equal(rollingReset) {
		t.Fatalf("rolling row=%+v", r.Details[0])
	}
	if r.Details[1].Label != "Week" || r.Details[1].Value != "61% used" {
		t.Fatalf("weekly row=%+v", r.Details[1])
	}
	if r.Details[2].Label != "Month" || r.Details[2].Value != "30% used" {
		t.Fatalf("monthly row=%+v", r.Details[2])
	}
}

func TestParseOpenCodeUsageSameDayResetShowsClockOnly(t *testing.T) {
	now := time.Date(2026, 11, 19, 12, 0, 0, 0, time.Local)
	r := ParseOpenCodeUsage(opencodePayload("",
		windowJSON(10, false, now.Add(2*time.Hour)),
		windowJSON(5, false, now.Add(time.Hour)),
		windowJSON(1, false, now.Add(30*time.Minute)),
	), now)
	if !strings.HasSuffix(r.Detail, " · resets 14:00") {
		t.Fatalf("detail=%q, want a same-day clock", r.Detail)
	}
}

func TestParseOpenCodeUsageExpiredRollingWindowCountsEmpty(t *testing.T) {
	now := time.Date(2026, 11, 19, 12, 0, 0, 0, time.Local)
	r := ParseOpenCodeUsage(opencodePayload("",
		windowJSON(80, false, now.Add(-time.Minute)),
		windowJSON(55, false, now.Add(48*time.Hour)),
		windowJSON(20, false, now.Add(20*24*time.Hour)),
	), now)
	if !r.OK() || *r.Used != 55 {
		t.Fatalf("got %+v, want the weekly window as the ring", r)
	}
	if !r.Reset5h.IsZero() {
		t.Fatalf("Reset5h=%v, want zero for an expired rolling window", r.Reset5h)
	}
	if !strings.Contains(r.Detail, "5h 0%") {
		t.Fatalf("detail=%q, want the expired window at 0 percent", r.Detail)
	}
	if !r.Details[0].ResetAt.IsZero() {
		t.Fatalf("expired row keeps reset %v", r.Details[0].ResetAt)
	}
}

func TestParseOpenCodeUsageMarksLimitReached(t *testing.T) {
	now := time.Date(2026, 11, 19, 12, 0, 0, 0, time.Local)
	r := ParseOpenCodeUsage(opencodePayload("",
		windowJSON(100, true, now.Add(time.Hour)),
		windowJSON(61, false, now.Add(72*time.Hour)),
		windowJSON(30, false, now.Add(480*time.Hour)),
	), now)
	if *r.Used != 100 {
		t.Fatalf("used=%v, want 100", *r.Used)
	}
	if !strings.HasSuffix(r.Detail, " · limit reached") {
		t.Fatalf("detail=%q, want the limit marker last", r.Detail)
	}
}

func TestParseOpenCodeUsageClampsPercent(t *testing.T) {
	now := time.Date(2026, 11, 19, 12, 0, 0, 0, time.Local)
	r := ParseOpenCodeUsage(opencodePayload("",
		windowJSON(140, false, now.Add(time.Hour)),
		windowJSON(-5, false, now.Add(72*time.Hour)),
		windowJSON(30, false, now.Add(480*time.Hour)),
	), now)
	if *r.Used != 100 {
		t.Fatalf("used=%v, want the high window clamped to 100", *r.Used)
	}
	if !strings.Contains(r.Detail, "week 0%") {
		t.Fatalf("detail=%q, want the negative window clamped to 0", r.Detail)
	}
}

func TestParseOpenCodeUsageFailsWithoutGoPlan(t *testing.T) {
	now := time.Now()
	for _, text := range []string{
		`{"data": {"workspace": {"name": "No Plan"}}}`,
		`{"data": {"workspace": {"name": "No Plan"}, "go": {}}}`,
		`{"data": {}}`,
	} {
		r := ParseOpenCodeUsage(text, now)
		if r.OK() || r.Detail != "This OpenCode workspace has no Go plan." {
			t.Fatalf("%s: got %+v", text, r)
		}
	}
}

func TestParseOpenCodeUsageUnreadableAnswer(t *testing.T) {
	r := ParseOpenCodeUsage(`opencode: unknown command "api"`, time.Now())
	if r.OK() || r.Detail != "OpenCode’s answer couldn’t be read." {
		t.Fatalf("got %+v", r)
	}
}

func TestOpenCodeKeepsJSONBesideWarnings(t *testing.T) {
	now := time.Date(2026, 11, 19, 12, 0, 0, 0, time.Local)
	payload := opencodePayload("Warned",
		windowJSON(43, false, now.Add(time.Hour)),
		windowJSON(12, false, now.Add(72*time.Hour)),
		windowJSON(3, false, now.Add(480*time.Hour)),
	)
	// OpenCodeWith joins stdout and stderr; a version warning must not hide the answer.
	r := ParseOpenCodeUsage(opencodeJSON("warning: new version available\n"+payload+"\n"), now)
	if !r.OK() || r.Plan != "Warned" {
		t.Fatalf("got %+v", r)
	}
}

func TestOpenCodeWithoutBinaryFails(t *testing.T) {
	r := OpenCodeWith("", time.Now())
	if r.OK() || r.Detail != "OpenCode isn’t installed or isn’t on PATH." {
		t.Fatalf("got %+v", r)
	}
}
