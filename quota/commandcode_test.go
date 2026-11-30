package quota

import (
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

const sampleCommandCodeCredits = `{"credits":{"monthlyCredits":8.39,"purchasedCredits":0,"freeCredits":0},"windowLimits":{"limited":true,"fiveHour":{"used":0.4775,"cap":3,"exceeded":false,"resetAt":1793678066798},"weekly":{"used":1.6081,"cap":6,"exceeded":false,"resetAt":1794246841606}}}`
const sampleCommandCodeSubscriptions = `{"success":true,"data":{"status":"active","planId":"individual-go-v1","currentPeriodEnd":"2026-12-02T17:48:57.000Z"}}`

func TestCommandCodeSuccessMapping(t *testing.T) {
	now := time.Date(2026, 11, 3, 1, 0, 0, 0, time.UTC)
	var creditsCalls, subsCalls atomic.Int32

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if got := r.Header.Get("Authorization"); got != "Bearer test-key" {
			t.Errorf("Authorization = %q, want Bearer test-key", got)
		}
		if got := r.Header.Get("Accept"); got != "application/json" {
			t.Errorf("Accept = %q, want application/json", got)
		}
		if got := r.Header.Get("User-Agent"); got != "agent-quota" {
			t.Errorf("User-Agent = %q, want agent-quota", got)
		}

		switch r.URL.Path {
		case "/alpha/billing/credits":
			creditsCalls.Add(1)
			w.WriteHeader(http.StatusOK)
			fmt.Fprint(w, sampleCommandCodeCredits)
		case "/alpha/billing/subscriptions":
			subsCalls.Add(1)
			w.WriteHeader(http.StatusOK)
			fmt.Fprint(w, sampleCommandCodeSubscriptions)
		case "/alpha/usage/summary":
			// No summary served: this test pins the no-summary fallback,
			// so the Month row stays balance text and no month window
			// joins the two len-checked windows below.
			http.NotFound(w, r)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	r := CommandCodeWith("test-key", srv.URL, now)
	if !r.OK() {
		t.Fatalf("not OK: %q", r.Detail)
	}

	// 5h: 0.4775 / 3 * 100 = 15.9166...%
	// week: 1.6081 / 6 * 100 = 26.8016...%
	// Ring Used = max(5h, week)
	wantUsed := 1.6081 / 6.0 * 100.0
	if r.Used == nil || *r.Used < wantUsed-1e-6 || *r.Used > wantUsed+1e-6 {
		t.Fatalf("used = %v, want %v", *r.Used, wantUsed)
	}

	if r.Plan != "Go" {
		t.Fatalf("plan = %q, want Go", r.Plan)
	}

	wantReset5h, _ := fromUnixMs(1793678066798)
	if !r.Reset5h.Equal(wantReset5h) {
		t.Fatalf("Reset5h = %v, want %v", r.Reset5h, wantReset5h)
	}

	if len(r.Windows) != 2 {
		t.Fatalf("windows = %+v, want 2 windows", r.Windows)
	}
	if r.Windows[0].Label != "5h" || Custom(r.Windows[0].Used, 0) != "16" {
		t.Errorf("window[0] = %+v, want 5h 16%%", r.Windows[0])
	}
	if r.Windows[1].Label != "week" || Custom(r.Windows[1].Used, 0) != "27" {
		t.Errorf("window[1] = %+v, want week 27%%", r.Windows[1])
	}

	// Details: windows, monthly summary, then each reported balance.
	if len(r.Details) != 6 {
		t.Fatalf("details = %+v, want windows, month, and three balances", r.Details)
	}
	if r.Details[0].Label != "5h" || r.Details[0].Value != "16% used" || !r.Details[0].ResetAt.Equal(wantReset5h) {
		t.Errorf("details[0] = %+v", r.Details[0])
	}
	wantResetWeek, _ := fromUnixMs(1794246841606)
	if r.Details[1].Label != "Week" || r.Details[1].Value != "27% used" || !r.Details[1].ResetAt.Equal(wantResetWeek) {
		t.Errorf("details[1] = %+v", r.Details[1])
	}
	wantPeriodEnd, _ := ParseTime("2026-12-02T17:48:57.000Z")
	if r.Details[2].Label != "Month" || r.Details[2].Value != "8.39 remaining" || !r.Details[2].ResetAt.Equal(wantPeriodEnd) {
		t.Errorf("details[2] = %+v", r.Details[2])
	}
	for i, want := range []Detail{
		{Label: "Monthly credits remaining", Value: "8.39"},
		{Label: "Purchased credits remaining", Value: "0"},
		{Label: "Free credits remaining", Value: "0"},
	} {
		if r.Details[3+i] != want {
			t.Errorf("details[%d] = %+v, want %+v", 3+i, r.Details[3+i], want)
		}
	}

	if !strings.Contains(r.Detail, "Go") || !strings.Contains(r.Detail, "5h 16%") || !strings.Contains(r.Detail, "week 27%") {
		t.Errorf("detail = %q", r.Detail)
	}
}

func TestCommandCodeMonthlyWindowFromUsageSummary(t *testing.T) {
	now := time.Date(2026, 11, 20, 12, 0, 0, 0, time.UTC)
	// Live account values: the summary spend plus the three credit balances.
	spend := 9.9047016722
	credits := `{"credits":{"monthlyCredits":0.0994464285,"purchasedCredits":0,"freeCredits":0},"windowLimits":{"limited":true,"fiveHour":{"used":0,"cap":3,"resetAt":0},"weekly":{"used":0,"cap":6,"resetAt":0}}}`

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/alpha/billing/credits":
			fmt.Fprint(w, credits)
		case "/alpha/billing/subscriptions":
			fmt.Fprint(w, sampleCommandCodeSubscriptions)
		case "/alpha/usage/summary":
			fmt.Fprint(w, `{"totalCost":9.9047016722,"periodBasis":"billing-period","periodStart":"2026-11-02T17:48:57.000Z"}`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	r := CommandCodeWith("test-key", srv.URL, now)
	if !r.OK() {
		t.Fatalf("not OK: %q", r.Detail)
	}

	// Month = spend over spend plus remaining credits. The 5h and week
	// windows are idle, so the ring matching the month percent proves the
	// month window joined the max.
	wantMonth := spend / (spend + 0.0994464285) * 100
	if len(r.Windows) != 3 {
		t.Fatalf("windows = %+v, want 5h, week, and month", r.Windows)
	}
	if r.Windows[2].Label != "month" || Custom(r.Windows[2].Used, 0) != "99" {
		t.Errorf("windows[2] = %+v, want month 99%%", r.Windows[2])
	}
	if r.Used == nil || *r.Used < wantMonth-1e-6 || *r.Used > wantMonth+1e-6 {
		t.Fatalf("used = %v, want %v", *r.Used, wantMonth)
	}

	wantPeriodEnd, _ := ParseTime("2026-12-02T17:48:57.000Z")
	if len(r.Details) != 6 {
		t.Fatalf("details = %+v, want windows, month, and three balances", r.Details)
	}
	month := r.Details[2]
	if month.Label != "Month" || month.Value != "99% used" || !month.ResetAt.Equal(wantPeriodEnd) {
		t.Errorf("details[2] = %+v, want month 99%% used with the period end as reset", month)
	}
	for i, want := range []Detail{
		{Label: "Monthly credits remaining", Value: "0.0994464285"},
		{Label: "Purchased credits remaining", Value: "0"},
		{Label: "Free credits remaining", Value: "0"},
	} {
		if r.Details[3+i] != want {
			t.Errorf("details[%d] = %+v, want %+v", 3+i, r.Details[3+i], want)
		}
	}

	// Only fiveHour feeds Reset5h; the month reset must not leak into it.
	if !r.Reset5h.IsZero() {
		t.Errorf("Reset5h = %v, want zero", r.Reset5h)
	}
	if !strings.Contains(r.Detail, "month 99%") {
		t.Errorf("detail = %q", r.Detail)
	}
}

func TestCommandCodeMonthWindowSpentOutReads100(t *testing.T) {
	now := time.Date(2026, 11, 20, 12, 0, 0, 0, time.UTC)
	raw := `{"credits":{"monthlyCredits":0,"purchasedCredits":0,"freeCredits":0},"windowLimits":{"limited":true,"fiveHour":{"used":0.5,"cap":3}}}`
	spend := 5.0
	r := ParseCommandCode(raw, "individual-go-v1", "2026-12-02T17:48:57.000Z", &spend, now)
	if !r.OK() {
		t.Fatalf("not OK: %q", r.Detail)
	}
	if len(r.Windows) != 2 {
		t.Fatalf("windows = %+v, want 5h and month", r.Windows)
	}
	if r.Windows[1].Label != "month" || r.Windows[1].Used != 100 {
		t.Errorf("windows[1] = %+v, want month 100%%", r.Windows[1])
	}
	if r.Used == nil || *r.Used != 100 {
		t.Errorf("used = %v, want 100", r.Used)
	}
	month := r.Details[1]
	if month.Label != "Month" || month.Value != "100% used" {
		t.Errorf("details[1] = %+v, want month 100%% used", month)
	}
}

func TestCommandCodeMalformedSummaryKeepsBalanceText(t *testing.T) {
	now := time.Date(2026, 11, 3, 1, 0, 0, 0, time.UTC)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/alpha/billing/credits":
			fmt.Fprint(w, sampleCommandCodeCredits)
		case "/alpha/billing/subscriptions":
			fmt.Fprint(w, sampleCommandCodeSubscriptions)
		case "/alpha/usage/summary":
			// totalCost is not a number, so the spend stays unknown.
			fmt.Fprint(w, `{"totalCost":"9.9"}`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	r := CommandCodeWith("test-key", srv.URL, now)
	if !r.OK() {
		t.Fatalf("not OK: %q", r.Detail)
	}
	for _, w := range r.Windows {
		if w.Label == "month" {
			t.Fatalf("windows = %+v, want no month window without a spend", r.Windows)
		}
	}
	wantPeriodEnd, _ := ParseTime("2026-12-02T17:48:57.000Z")
	for _, d := range r.Details {
		if d.Label == "Month" {
			if d.Value != "8.39 remaining" || !d.ResetAt.Equal(wantPeriodEnd) {
				t.Errorf("month = %+v, want balance text with the period end", d)
			}
			return
		}
	}
	t.Fatalf("details = %+v, want Month balance text", r.Details)
}

func TestCommandCodeMonthlyUsageUsesTheGrantedCredits(t *testing.T) {
	now := time.Date(2026, 11, 3, 10, 0, 0, 0, time.UTC)
	raw := `{"credits":{"monthlyCredits":2,"monthlyCreditsGranted":8},"windowLimits":{"limited":true,"weekly":{"used":1,"cap":6}}}`
	r := ParseCommandCode(raw, "individual-go-v1", "2026-12-02T17:48:57.000Z", nil, now)
	if len(r.Details) != 3 {
		t.Fatalf("details = %+v, want week, Month, and monthly balance", r.Details)
	}
	month := r.Details[1]
	wantPeriodEnd, _ := ParseTime("2026-12-02T17:48:57.000Z")
	if month.Label != "Month" || month.Value != "75% used" || !month.ResetAt.Equal(wantPeriodEnd) {
		t.Fatalf("month = %+v", month)
	}
	if r.Details[2] != (Detail{Label: "Monthly credits remaining", Value: "2"}) {
		t.Fatalf("monthly balance = %+v", r.Details[2])
	}
}

func TestCommandCodeDoesNotSumMissingBalanceComponents(t *testing.T) {
	raw := `{"credits":{"monthlyCredits":-1,"purchasedCredits":0},"windowLimits":{"limited":false}}`
	got := ParseCommandCode(raw, "", "", nil, time.Now())
	want := []Detail{{Label: "Purchased credits remaining", Value: "0"}}
	if !got.OK() || len(got.Details) != 1 || got.Details[0] != want[0] {
		t.Fatalf("details = %#v, want %#v", got.Details, want)
	}
}

func TestCommandCodePartialBalanceKeepsMonthlyReset(t *testing.T) {
	now := time.Date(2026, 11, 3, 10, 0, 0, 0, time.UTC)
	raw := `{"credits":{"monthlyCredits":7,"purchasedCredits":99},"windowLimits":{"limited":true,"weekly":{"used":1,"cap":6}}}`
	end := "2026-12-02T17:48:57.000Z"
	r := ParseCommandCode(raw, "individual-go-v1", end, nil, now)
	wantReset, _ := ParseTime(end)
	for _, detail := range r.Details {
		if detail.Label == "Month" {
			if detail.Value != "7 monthly credits remaining" || !detail.ResetAt.Equal(wantReset) {
				t.Fatalf("month = %+v", detail)
			}
			return
		}
	}
	t.Fatalf("monthly reset missing from details: %+v", r.Details)
}

func TestCommandCodeExpiredWindow(t *testing.T) {
	// 10:00 UTC is after 5h resetAt (~03:54 UTC), but before weekly reset (~Nov 9)
	now := time.Date(2026, 11, 3, 10, 0, 0, 0, time.UTC)
	r := ParseCommandCode(sampleCommandCodeCredits, "individual-go-v1", "2026-12-02T17:48:57.000Z", nil, now)
	if !r.OK() {
		t.Fatalf("not OK: %q", r.Detail)
	}

	// Ring falls back to the weekly %
	wantUsed := 1.6081 / 6.0 * 100.0
	if r.Used == nil || *r.Used < wantUsed-1e-6 || *r.Used > wantUsed+1e-6 {
		t.Fatalf("used = %v, want %v", *r.Used, wantUsed)
	}

	// No Reset5h when expired
	if !r.Reset5h.IsZero() {
		t.Fatalf("Reset5h = %v, want zero time for expired 5h window", r.Reset5h)
	}

	if len(r.Windows) != 2 {
		t.Fatalf("windows = %+v, want 2 windows", r.Windows)
	}
	if r.Windows[0].Label != "5h" || r.Windows[0].Used != 0 {
		t.Errorf("window[0] = %+v, want 5h 0%%", r.Windows[0])
	}
	if r.Windows[1].Label != "week" || Custom(r.Windows[1].Used, 0) != "27" {
		t.Errorf("window[1] = %+v, want week 27%%", r.Windows[1])
	}

	// 5h row shows 0% used, no ResetAt
	if len(r.Details) < 2 {
		t.Fatalf("details = %+v, want both window details", r.Details)
	}
	if r.Details[0].Label != "5h" || r.Details[0].Value != "0% used" || !r.Details[0].ResetAt.IsZero() {
		t.Errorf("details[0] = %+v", r.Details[0])
	}
	wantResetWeek, _ := fromUnixMs(1794246841606)
	if r.Details[1].Label != "Week" || r.Details[1].Value != "27% used" || !r.Details[1].ResetAt.Equal(wantResetWeek) {
		t.Errorf("details[1] = %+v", r.Details[1])
	}

	if !strings.Contains(r.Detail, "5h 0%") || !strings.Contains(r.Detail, "week 27%") {
		t.Errorf("detail = %q", r.Detail)
	}
}

func TestCommandCodePlanParsing(t *testing.T) {
	cases := []struct {
		planId string
		want   string
	}{
		{"individual-go-v1", "Go"},
		{"teams-pro", "Teams Pro"},
		{"teams-enterprise-v2", "Teams Enterprise"},
		{"starter", "Starter"},
		{"", ""},
	}
	for _, c := range cases {
		got := parseCommandCodePlan(c.planId)
		if got != c.want {
			t.Errorf("parseCommandCodePlan(%q) = %q, want %q", c.planId, got, c.want)
		}
	}
}

func TestCommandCodeSubscriptionsFailureKeepsReading(t *testing.T) {
	now := time.Date(2026, 11, 3, 1, 0, 0, 0, time.UTC)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/alpha/billing/credits" {
			w.WriteHeader(http.StatusOK)
			fmt.Fprint(w, sampleCommandCodeCredits)
		} else {
			w.WriteHeader(http.StatusInternalServerError)
		}
	}))
	defer srv.Close()

	r := CommandCodeWith("test-key", srv.URL, now)
	if !r.OK() {
		t.Fatalf("not OK: %q", r.Detail)
	}
	if r.Plan != "" {
		t.Errorf("plan = %q, want empty when subscriptions endpoint fails", r.Plan)
	}
	// Usage reading still populated
	if r.Used == nil {
		t.Fatal("used is nil")
	}
}

func TestCommandCodeSubscriptionsRateLimitBackoff(t *testing.T) {
	ResetBackoff()
	t.Cleanup(ResetBackoff)

	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		if r.URL.Path == "/alpha/billing/credits" {
			w.WriteHeader(http.StatusOK)
			fmt.Fprint(w, sampleCommandCodeCredits)
		} else {
			w.Header().Set("Retry-After", "120")
			w.WriteHeader(http.StatusTooManyRequests)
		}
	}))
	defer srv.Close()

	t0 := time.Date(2026, 11, 3, 1, 0, 0, 0, time.UTC)
	r1 := CommandCodeWith("key", srv.URL, t0)
	if got := calls.Load(); got != 3 {
		t.Fatalf("expected 3 calls (credits, subscriptions, summary), got %d", got)
	}
	// Initial reading is still returned OK without plan
	if !r1.OK() {
		t.Fatalf("expected OK reading, got %q", r1.Detail)
	}
	if r1.Plan != "" {
		t.Errorf("plan = %q, want empty", r1.Plan)
	}

	// Subsequent read is blocked by backoff on that host
	r2 := CommandCodeWith("key", srv.URL, t0.Add(time.Minute))
	if got := calls.Load(); got != 3 {
		t.Fatalf("expected 3 calls (no new HTTP requests), got %d", got)
	}
	if r2.OK() || !strings.Contains(r2.Detail, "Command Code is limiting usage checks") {
		t.Fatalf("r2 detail = %q", r2.Detail)
	}
}

func TestCommandCodeAuthRefused(t *testing.T) {
	now := time.Now()
	for _, status := range []int{http.StatusUnauthorized, http.StatusForbidden} {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.WriteHeader(status)
		}))
		r := CommandCodeWith("bad-key", srv.URL, now)
		srv.Close()
		if r.OK() {
			t.Fatalf("status %d returned OK reading", status)
		}
		wantMsg := "Command Code refused your sign-in — run commandcode to renew it."
		if r.Detail != wantMsg {
			t.Fatalf("detail = %q, want %q", r.Detail, wantMsg)
		}
	}
}

func TestCommandCodeRateLimitBackoff(t *testing.T) {
	ResetBackoff()
	t.Cleanup(ResetBackoff)

	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		w.Header().Set("Retry-After", "120")
		w.WriteHeader(http.StatusTooManyRequests)
	}))
	defer srv.Close()

	t0 := time.Date(2026, 11, 3, 10, 0, 0, 0, time.UTC)
	r1 := CommandCodeWith("key", srv.URL, t0)
	if got := calls.Load(); got != 1 {
		t.Fatalf("expected 1 call, got %d", got)
	}
	if r1.OK() || !strings.Contains(r1.Detail, "Command Code is limiting usage checks") {
		t.Fatalf("r1 detail = %q", r1.Detail)
	}

	// Second read inside backoff: 0 HTTP calls
	r2 := CommandCodeWith("key", srv.URL, t0.Add(time.Minute))
	if got := calls.Load(); got != 1 {
		t.Fatalf("expected 1 call, got %d", got)
	}
	if r2.OK() || !strings.Contains(r2.Detail, "Command Code is limiting usage checks") {
		t.Fatalf("r2 detail = %q", r2.Detail)
	}
}

func TestCommandCodeBadJSONAndNoLimits(t *testing.T) {
	now := time.Now()
	// Bad JSON
	if r := ParseCommandCode("not json", "", "", nil, now); r.OK() {
		t.Fatal("expected failure on bad JSON")
	}

	// limited is false -> unlimited precedent (OK reading, 0%, Summary/plan says "Unlimited")
	rawNotLimited := `{"credits":{"monthlyCredits":10},"windowLimits":{"limited":false}}`
	rNoPlan := ParseCommandCode(rawNotLimited, "", "", nil, now)
	if !rNoPlan.OK() {
		t.Fatalf("not limited without plan failed: %q", rNoPlan.Detail)
	}
	if rNoPlan.Used == nil || *rNoPlan.Used != 0 {
		t.Errorf("used = %v, want 0", rNoPlan.Used)
	}
	if rNoPlan.Plan != "Unlimited" || rNoPlan.Summary != "Unlimited" || rNoPlan.Detail != "Unlimited" {
		t.Errorf("plan=%q summary=%q detail=%q", rNoPlan.Plan, rNoPlan.Summary, rNoPlan.Detail)
	}
	if len(rNoPlan.Details) != 2 || rNoPlan.Details[0] != (Detail{Label: "Month", Value: "10 monthly credits remaining"}) || rNoPlan.Details[1] != (Detail{Label: "Monthly credits remaining", Value: "10"}) {
		t.Errorf("details = %+v", rNoPlan.Details)
	}

	rWithPlan := ParseCommandCode(rawNotLimited, "individual-go-v1", "", nil, now)
	if !rWithPlan.OK() {
		t.Fatalf("not limited with plan failed: %q", rWithPlan.Detail)
	}
	if rWithPlan.Used == nil || *rWithPlan.Used != 0 {
		t.Errorf("used = %v, want 0", rWithPlan.Used)
	}
	if rWithPlan.Plan != "Go" || rWithPlan.Summary != "Unlimited" || rWithPlan.Detail != "Go · Unlimited" {
		t.Errorf("plan=%q summary=%q detail=%q", rWithPlan.Plan, rWithPlan.Summary, rWithPlan.Detail)
	}

	// missing windows
	rawNoWindows := `{"credits":{"monthlyCredits":10},"windowLimits":{"limited":true}}`
	if r := ParseCommandCode(rawNoWindows, "", "", nil, now); r.OK() || r.Detail != "Command Code reported no usage limits." {
		t.Fatalf("no windows r = %+v", r)
	}
}
