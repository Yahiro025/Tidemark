package quota

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"

	"agent-quota/internal/core"
	"agent-quota/internal/proc"
)

// Command Code is the CLI assistant with billing and window limits at api.commandcode.ai.
// The apiKey is read from %USERPROFILE%\.commandcode\auth.json read-only, never logged,
// and never cached.

const CommandCodeBaseURL = "https://api.commandcode.ai"

func CommandCodeHome() string {
	return filepath.Join(proc.Home(), ".commandcode")
}

func CommandCodeAuth() string {
	return filepath.Join(CommandCodeHome(), "auth.json")
}

func CommandCodePresent() bool {
	return presentFile(CommandCodeAuth())
}

func CommandCode(now time.Time) Reading {
	return CommandCodeAt(CommandCodeAuth(), CommandCodeBaseURL, now)
}

func CommandCodeAt(authPath, baseURL string, now time.Time) Reading {
	if st, err := os.Stat(authPath); err != nil || !st.Mode().IsRegular() {
		return Fail("Sign in to Command Code first.")
	}
	b, err := core.ReadFile(authPath)
	if err != nil {
		return Fail(fmt.Sprintf("Couldn’t read Command Code’s sign-in: %v", err))
	}
	var auth struct {
		ApiKey string `json:"apiKey"`
	}
	if err := json.Unmarshal(b, &auth); err != nil {
		return Fail("Couldn’t read Command Code’s sign-in.")
	}
	if strings.TrimSpace(auth.ApiKey) == "" {
		return Fail("Sign in to Command Code first.")
	}
	return CommandCodeWith(auth.ApiKey, baseURL, now)
}

func CommandCodeWith(apiKey, baseURL string, now time.Time) Reading {
	creditsURL := baseURL + "/alpha/billing/credits"
	if r, blocked := checkBackoff(creditsURL, now); blocked {
		return r
	}

	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()

	creditsBody, status, header, ok := commandCodeGet(ctx, creditsURL, apiKey)
	switch {
	case !ok:
		return Fail("Couldn’t reach api.commandcode.ai.")
	case status == 401 || status == 403:
		return Fail("Command Code refused your sign-in — run commandcode to renew it.")
	case status == 429:
		return recordBackoff(creditsURL, "Command Code", header.Get("Retry-After"), now)
	case status < 200 || status >= 300:
		return Fail(fmt.Sprintf("api.commandcode.ai answered %d.", status))
	}
	clearBackoff(creditsURL)

	// Subscriptions endpoint gives the planId and currentPeriodEnd.
	// A failure here does not discard the usage reading.
	var planId, currentPeriodEnd string
	subsURL := baseURL + "/alpha/billing/subscriptions"
	if subsBody, sStatus, sHeader, sOK := commandCodeGet(ctx, subsURL, apiKey); sOK {
		if sStatus == 429 {
			recordBackoff(subsURL, "Command Code", sHeader.Get("Retry-After"), now)
		} else if sStatus == 200 {
			var subResp struct {
				Success bool `json:"success"`
				Data    struct {
					PlanId           string `json:"planId"`
					CurrentPeriodEnd string `json:"currentPeriodEnd"`
				} `json:"data"`
			}
			if err := json.Unmarshal([]byte(subsBody), &subResp); err == nil && subResp.Success {
				planId = subResp.Data.PlanId
				currentPeriodEnd = subResp.Data.CurrentPeriodEnd
			}
		}
	}

	// The usage summary gives the billing-period spend. A failure here
	// leaves the spend unknown and does not discard the credits reading.
	var spend *float64
	summaryURL := baseURL + "/alpha/usage/summary"
	if sumBody, sumStatus, sumHeader, sumOK := commandCodeGet(ctx, summaryURL, apiKey); sumOK {
		if sumStatus == 429 {
			recordBackoff(summaryURL, "Command Code", sumHeader.Get("Retry-After"), now)
		} else if sumStatus == 200 {
			if root, ok := parse(sumBody); ok {
				if total := numOf(root, "totalCost"); total != nil && validCreditAmount(*total) {
					spend = total
				}
			}
		}
	}

	return ParseCommandCode(creditsBody, planId, currentPeriodEnd, spend, now)
}

func commandCodeGet(ctx context.Context, url, apiKey string) (string, int, http.Header, bool) {
	req, err := http.NewRequestWithContext(ctx, "GET", url, nil)
	if err != nil {
		return "", 0, nil, false
	}
	req.Header.Set("Authorization", "Bearer "+apiKey)
	req.Header.Set("Accept", "application/json")
	req.Header.Set("User-Agent", "agent-quota")
	res, err := http.DefaultClient.Do(req)
	if err != nil {
		return "", 0, nil, false
	}
	defer res.Body.Close()
	b, err := io.ReadAll(io.LimitReader(res.Body, 16<<20))
	if err != nil {
		return "", 0, nil, false
	}
	return core.Lossy(b), res.StatusCode, res.Header, true
}

// ParseCommandCode parses the credits response into a Reading. The spend is
// the billing-period totalCost from /alpha/usage/summary, nil when unknown.
func ParseCommandCode(creditsJSON, planId, currentPeriodEnd string, spend *float64, now time.Time) Reading {
	root, ok := parse(creditsJSON)
	if !ok {
		return Fail("Command Code’s answer couldn’t be read.")
	}

	windowLimits, ok := objOf(root, "windowLimits")
	if !ok {
		return Fail("Command Code reported no usage limits.")
	}

	if limitedVal, ok := windowLimits.Get("limited"); ok {
		if b, err := limitedVal.Bool(); err == nil && !b {
			plan := parseCommandCodePlan(planId)
			detail := "Unlimited"
			if plan != "" {
				detail = plan + " · Unlimited"
			} else {
				plan = "Unlimited"
			}
			r := newReading(0, detail)
			r.Plan = plan
			r.Summary = "Unlimited"
			if creditsObj, hasCredits := objOf(root, "credits"); hasCredits {
				// Unlimited accounts have no windows, so the month row
				// stays the balance text even when a spend is known.
				r.Details = append(r.Details, commandCodeCreditDetails(creditsObj, currentPeriodEnd, nil)...)
			}
			return r
		}
	}

	type rawWindow struct {
		used  float64
		reset *time.Time
		ok    bool
	}

	readWindow := func(name string) rawWindow {
		o, ok := objOf(windowLimits, name)
		if !ok {
			return rawWindow{}
		}
		usedVal := numOf(o, "used")
		capVal := numOf(o, "cap")
		if usedVal == nil || capVal == nil || *capVal <= 0 {
			return rawWindow{}
		}
		pct := min(max(*usedVal / *capVal * 100, 0), 100)
		var reset *time.Time
		if r := numOf(o, "resetAt"); r != nil && *r > 0 {
			if t, ok := fromUnixMs(*r); ok {
				reset = &t
			}
		}
		if reset != nil && !reset.After(now) {
			pct = 0
			reset = nil
		}
		return rawWindow{used: pct, reset: reset, ok: true}
	}

	w5h := readWindow("fiveHour")
	wWeek := readWindow("weekly")

	if !w5h.ok && !wWeek.ok {
		return Fail("Command Code reported no usage limits.")
	}

	var windows []Window
	var details []Detail
	topUsed := 0.0
	var topReset *time.Time
	var reset5h time.Time

	if w5h.ok {
		windows = append(windows, Window{Label: "5h", Used: w5h.used})
		details = append(details, percentDetail("5h", w5h.used, w5h.reset))
		topUsed = w5h.used
		topReset = w5h.reset
		if w5h.reset != nil && w5h.reset.After(now) {
			reset5h = *w5h.reset
		}
	}

	if wWeek.ok {
		windows = append(windows, Window{Label: "week", Used: wWeek.used})
		details = append(details, percentDetail("week", wWeek.used, wWeek.reset))
		if !w5h.ok || wWeek.used > topUsed || (topReset == nil && wWeek.reset != nil) {
			topUsed = wWeek.used
			topReset = wWeek.reset
		}
	}

	// The month window comes from the billing-period spend plus every
	// remaining credit, matching the Command Code CLI's own bundle. Accounts
	// without a summary keep the balance-only Month text below.
	if creditsObj, hasCredits := objOf(root, "credits"); hasCredits {
		if mUsed, ok := commandCodeMonthUsage(creditsObj, spend); ok {
			windows = append(windows, Window{Label: "month", Used: mUsed})
			if mUsed > topUsed {
				topUsed = mUsed
				if end := commandCodePeriodEnd(currentPeriodEnd); end != nil {
					topReset = end
				}
			}
		}
		details = append(details, commandCodeCreditDetails(creditsObj, currentPeriodEnd, spend)...)
	}

	plan := parseCommandCodePlan(planId)
	planText := ""
	if plan != "" {
		planText = plan + " · "
	}

	parts := make([]string, len(windows))
	for i, w := range windows {
		parts[i] = fmt.Sprintf("%s %s%%", w.Label, Custom(w.Used, 0))
	}

	resetText := ""
	if topReset != nil {
		shown := FormatLocal(*topReset, "d MMM HH:mm")
		if sameLocalDay(*topReset, now) {
			shown = FormatLocal(*topReset, "HH:mm")
		}
		resetText = " · resets " + shown
	}

	detail := planText + strings.Join(parts, " · ") + resetText
	r := newReading(topUsed, detail)
	r.Reset5h = reset5h
	r.Plan = plan
	r.Summary = "Usage limits"
	r.Windows = windows
	r.Details = details
	return r
}

// commandCodeMonthUsage mirrors the Command Code CLI's own bundle: the
// monthly percent is the billing-period spend over that spend plus every
// remaining credit balance. A missing or invalid balance counts as zero,
// and a spent-out month reads 100% rather than dividing by zero.
func commandCodeMonthUsage(creditsObj core.JSON, spend *float64) (float64, bool) {
	if spend == nil || !validCreditAmount(*spend) {
		return 0, false
	}
	remaining := 0.0
	for _, field := range []string{"monthlyCredits", "purchasedCredits", "freeCredits"} {
		if v := numOf(creditsObj, field); v != nil && validCreditAmount(*v) {
			remaining += *v
		}
	}
	total := *spend + remaining
	if total <= 0 {
		return 0, false
	}
	return min(max(*spend/total*100, 0), 100), true
}

// commandCodePeriodEnd is the subscription period end as a reset, nil when
// the subscriptions call did not report a parseable one.
func commandCodePeriodEnd(currentPeriodEnd string) *time.Time {
	if currentPeriodEnd == "" {
		return nil
	}
	if t, ok := ParseTime(currentPeriodEnd); ok {
		return &t
	}
	return nil
}

func parseCommandCodeMonth(creditsObj core.JSON, currentPeriodEnd string, spend *float64) (Detail, bool) {
	if spend != nil && validCreditAmount(*spend) {
		used, ok := commandCodeMonthUsage(creditsObj, spend)
		if !ok {
			// A summary with zero spend and zero credits has no
			// denominator, so there is no monthly percent to show.
			return Detail{}, false
		}
		return percentDetail("month", used, commandCodePeriodEnd(currentPeriodEnd)), true
	}
	monthly := numOf(creditsObj, "monthlyCredits")
	if monthly == nil || !validCreditAmount(*monthly) {
		return Detail{}, false
	}
	d := Detail{Label: "Month"}
	if granted := numOf(creditsObj, "monthlyCreditsGranted"); granted != nil &&
		validCreditAmount(*granted) && *granted > 0 {
		used := min(max((*granted-*monthly) / *granted * 100, 0), 100)
		d.Value = Custom(used, 0) + "% used"
	} else {
		purchased, free := numOf(creditsObj, "purchasedCredits"), numOf(creditsObj, "freeCredits")
		if purchased != nil && free != nil && validCreditAmount(*purchased) && validCreditAmount(*free) {
			remaining := *monthly + *purchased + *free
			if !validCreditAmount(remaining) {
				return Detail{}, false
			}
			d.Value = Custom(remaining, 2) + " remaining"
		} else {
			d.Value = Custom(*monthly, 2) + " monthly credits remaining"
		}
	}
	if currentPeriodEnd != "" {
		if t, ok := ParseTime(currentPeriodEnd); ok {
			d.ResetAt = t
		}
	}
	return d, true
}

func commandCodeCreditDetails(creditsObj core.JSON, currentPeriodEnd string, spend *float64) []Detail {
	var details []Detail
	if month, ok := parseCommandCodeMonth(creditsObj, currentPeriodEnd, spend); ok {
		details = append(details, month)
	}
	for _, component := range []struct{ field, label string }{
		{"monthlyCredits", "Monthly"},
		{"purchasedCredits", "Purchased"},
		{"freeCredits", "Free"},
	} {
		if value := numOf(creditsObj, component.field); value != nil {
			if d, ok := creditsRemainingDetail(component.label, *value); ok {
				details = append(details, d)
			}
		}
	}
	return details
}

func parseCommandCodePlan(planId string) string {
	if planId == "" {
		return ""
	}
	isTeams := strings.HasPrefix(planId, "teams-")
	s := strings.TrimPrefix(planId, "individual-")
	s = strings.TrimPrefix(s, "teams-")

	// Strip trailing -vN (e.g. -v1)
	if idx := strings.LastIndex(s, "-v"); idx >= 0 {
		rest := s[idx+2:]
		allDigits := true
		for _, c := range rest {
			if c < '0' || c > '9' {
				allDigits = false
				break
			}
		}
		if allDigits && len(rest) > 0 {
			s = s[:idx]
		}
	}

	parts := strings.Split(s, "-")
	for i, p := range parts {
		parts[i] = capital(p)
	}
	name := strings.Join(parts, " ")
	if isTeams {
		name = "Teams " + name
	}
	return name
}
