// Package quota is Core/Quota.cs: how much of each AI tool's plan is used. None of them
// publishes a quota API, so each is read the way the tool itself exposes it, read-only,
// and nothing leaves the PC except each tool's own usage request with its own sign-in:
//
//	Kiro CLI     `kiro-cli chat --no-interactive /usage`, the CLI's printed report.
//	Codex        the live account usage the CLI shows; its session-log snapshot offline.
//	Open Design  the bundled Vela CLI's Coding Plan preflight, with its signed-in profile.
//	Claude Code  api.anthropic.com/api/oauth/usage, with Claude Code's own sign-in.
//
// The parsers here take text and a clock, so they are tested on their own. The readers
// that touch the disk, the network and kiro-cli are in read.go, and OwlApp's five-minute
// refresh is schedule.go.
package quota

import (
	"fmt"
	"math"
	"strconv"
	"strings"
	"time"
	"unicode"
	"unicode/utf8"

	"github.com/dlclark/regexp2"

	"agent-quota/internal/core"
)

// Reading is one reading of how much of a plan is used. Used is nil when there is nothing
// to show; Detail then says why ("kiro-cli not found", "Sign in to Open Design"). Reset5h is
// the instant the five-hour rolling window lifts, or zero when there is no usable one
// (none reported, or already passed): the UI formats countdowns and clock times from the
// instant so a weekly window's reset is never mistaken for the 5h one, which the Detail
// text can't say apart.
type Reading struct {
	Used         *float64
	Detail       string
	Reset5h      time.Time
	Plan         string
	Summary      string
	ResetLabel   string
	Windows      []Window
	Groups       []Group
	Details      []Detail
	ResetCredits *ResetCredits
	ObservedAt   time.Time
}

// Detail keeps a reported quota fact and its own reset together. ResetText
// preserves dates that the source reports without a time or time zone.
type Detail struct {
	Label, Value string
	ResetAt      time.Time
	ResetText    string
}

func percentDetail(label string, used float64, reset *time.Time) Detail {
	d := Detail{Label: capital(label), Value: Custom(used, 0) + "% used"}
	if reset != nil {
		d.ResetAt = *reset
	}
	return d
}

func validCreditAmount(value float64) bool {
	return value >= 0 && !math.IsInf(value, 0)
}

func creditsRemainingDetail(label string, value float64) (Detail, bool) {
	if !validCreditAmount(value) {
		return Detail{}, false
	}
	if value == 0 {
		value = 0
	}
	return Detail{
		Label: label + " credits remaining",
		Value: strconv.FormatFloat(value, 'f', -1, 64),
	}, true
}

// Window and Group retain the source's quota boundaries so the inspector does
// not have to reconstruct percentages or model groups from display strings.
type Window struct {
	Label string
	Used  float64
}

type Group struct {
	Name    string
	Windows []Window
}
type ResetCreditStatus string

const (
	ResetCreditsAvailable   ResetCreditStatus = "available"
	ResetCreditsStale       ResetCreditStatus = "stale"
	ResetCreditsUnsupported ResetCreditStatus = "unsupported"
	ResetCreditsUnavailable ResetCreditStatus = "unavailable"
)

type ResetCreditKind string

const (
	ResetCreditSession ResetCreditKind = "session"
	ResetCreditWeekly  ResetCreditKind = "weekly"
	ResetCreditFable   ResetCreditKind = "fable"
	ResetCreditFull    ResetCreditKind = "full"
	ResetCreditUnknown ResetCreditKind = "unknown"
)

type ResetCreditGrant struct {
	Kind      ResetCreditKind `json:"kind"`
	Count     int             `json:"count"`
	ExpiresAt time.Time       `json:"expiresAt,omitzero"`
}

type ResetCredits struct {
	Status     ResetCreditStatus  `json:"status"`
	Reason     string             `json:"reason,omitempty"`
	ObservedAt time.Time          `json:"observedAt,omitzero"`
	Grants     []ResetCreditGrant `json:"grants,omitempty"`
}

func (r Reading) OK() bool { return r.Used != nil }

func Fail(why string) Reading { return Reading{Detail: why} }

func newReading(used float64, detail string) Reading { return Reading{Used: &used, Detail: detail} }

// Notch items: what the resting notch can show, the AI quotas (Core/Layout.cs NotchItem).
const (
	ItemKiro        = "kiro"
	ItemCodex       = "codex"
	ItemOpenDesign  = "opendesign"
	ItemClaude      = "claude"
	ItemCopilot     = "copilot"
	ItemDevin       = "devin"
	ItemAntigravity = "antigravity"
	ItemGrokBot     = "grokbot"
	ItemCommandCode = "commandcode"
	ItemQoder       = "qoder"
	ItemOpenCode    = "opencode"
)

var ItemAll = [11]string{ItemClaude, ItemKiro, ItemCodex, ItemOpenDesign, ItemCopilot, ItemDevin, ItemAntigravity, ItemGrokBot, ItemCommandCode, ItemQoder, ItemOpenCode}

func ItemTitle(id string) string {
	switch id {
	case ItemClaude:
		return "Claude Code quota"
	case ItemKiro:
		return "Kiro CLI quota"
	case ItemCodex:
		return "Codex quota"
	case ItemOpenDesign:
		return "Open Design quota"
	case ItemCopilot:
		return "GitHub Copilot quota"
	case ItemDevin:
		return "Devin quota"
	case ItemAntigravity:
		return "Antigravity quota"
	case ItemGrokBot:
		return "Grok Bot quota"
	case ItemCommandCode:
		return "Command Code quota"
	case ItemQoder:
		return "Qoder quota"
	case ItemOpenCode:
		return "OpenCode quota"
	}
	return id
}

// ItemShort is the name beside a quota on the notch.
func ItemShort(id string) string {
	switch id {
	case ItemClaude:
		return "Claude"
	case ItemKiro:
		return "Kiro"
	case ItemCodex:
		return "Codex"
	case ItemOpenDesign:
		return "Open Design"
	case ItemCopilot:
		return "Copilot"
	case ItemDevin:
		return "Devin"
	case ItemAntigravity:
		return "Antigravity"
	case ItemGrokBot:
		return "Grok Bot"
	case ItemCommandCode:
		return "Command Code"
	case ItemQoder:
		return "Qoder"
	case ItemOpenCode:
		return "OpenCode"
	}
	return id
}

// MARK: Time, as the C# reads and shows it

// DateTimeOffset.FromUnixTimeSeconds's range: 0001-01-01 to 9999-12-31.
const (
	minUnix = -62_135_596_800
	maxUnix = 253_402_300_799
)

// satInt64 is Rust's `as i64` on a float: it truncates, saturates, and takes NaN to 0.
func satInt64(f float64) int64 {
	switch {
	case f != f:
		return 0
	case f >= 9.223372036854775807e18:
		return math.MaxInt64
	case f <= -9.223372036854775808e18:
		return math.MinInt64
	}
	return int64(f)
}

// fromUnixSecs is DateTimeOffset.FromUnixTimeSeconds((long)v): the cast truncates, and a
// value outside the range throws (false here).
func fromUnixSecs(v float64) (time.Time, bool) {
	s := satInt64(v)
	if s < minUnix || s > maxUnix {
		return time.Time{}, false
	}
	return time.Unix(s, 0).UTC(), true
}

func fromUnixMs(v float64) (time.Time, bool) {
	ms := satInt64(v)
	if ms < minUnix*1000 || ms > maxUnix*1000+999 {
		return time.Time{}, false
	}
	return time.UnixMilli(ms).UTC(), true
}

func floorDiv(a, b int64) int64 {
	q := a / b
	if a%b != 0 && (a < 0) != (b < 0) {
		q--
	}
	return q
}

// ParseTime is DateTimeOffset.TryParse for the ISO 8601 stamps these tools write: an
// offset or Z is kept, none means local time (as .NET assumes). The instant, in UTC.
func ParseTime(s string) (time.Time, bool) {
	st, ok := core.ParseStamp(strings.TrimSpace(s))
	if !ok {
		return time.Time{}, false
	}
	ticks := st.UTCTicks() - 621_355_968_000_000_000
	secs := floorDiv(ticks, 10_000_000)
	return time.Unix(secs, (ticks-secs*10_000_000)*100).UTC(), true
}

var months = [12]string{"Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"}

// FormatLocal is a .NET date pattern made of d, MMM, HH and mm, in local time. MMM is
// English (C# uses the current culture's names).
func FormatLocal(t time.Time, pattern string) string {
	l := t.In(time.Local)
	var o strings.Builder
	for rest := pattern; rest != ""; {
		switch {
		case strings.HasPrefix(rest, "MMM"):
			o.WriteString(months[l.Month()-1])
			rest = rest[3:]
		case strings.HasPrefix(rest, "HH"):
			fmt.Fprintf(&o, "%02d", l.Hour())
			rest = rest[2:]
		case strings.HasPrefix(rest, "mm"):
			fmt.Fprintf(&o, "%02d", l.Minute())
			rest = rest[2:]
		case strings.HasPrefix(rest, "d"):
			o.WriteString(strconv.Itoa(l.Day()))
			rest = rest[1:]
		default:
			_, n := utf8.DecodeRuneInString(rest)
			o.WriteString(rest[:n])
			rest = rest[n:]
		}
	}
	return o.String()
}

// sameLocalDay: both times fall on one calendar day here.
func sameLocalDay(a, b time.Time) bool {
	ay, am, ad := a.In(time.Local).Date()
	by, bm, bd := b.In(time.Local).Date()
	return ay == by && am == bm && ad == bd
}

// MARK: JSON bits

// numOf is Quota.N: a number property of an object, else nil.
func numOf(o core.JSON, name string) *float64 {
	v, ok := o.Get(name)
	if !ok || v.Kind() != core.NumKind {
		return nil
	}
	f, err := v.F64()
	if err != nil {
		return nil
	}
	return &f
}

func strOf(o core.JSON, name string) *string {
	v, ok := o.Get(name)
	if !ok {
		return nil
	}
	s, ok := v.AsStr()
	if !ok {
		return nil
	}
	return &s
}

func objOf(o core.JSON, name string) (core.JSON, bool) {
	v, ok := o.Get(name)
	return v, ok && v.Kind() == core.ObjKind
}

// parse is JsonDocument.Parse with its default options: what System.Text.Json refuses,
// this refuses.
func parse(text string) (core.JSON, bool) {
	v, err := core.ParseJSON(text)
	return v, err == nil
}

// capital is char.ToUpperInvariant(s[0]) + s[1..], on UTF-16 units as C# indexes them (a
// surrogate pair stays as it is).
func capital(s string) string {
	r, n := utf8.DecodeRuneInString(s)
	if n == 0 {
		return ""
	}
	if r > 0xFFFF {
		return s
	}
	return string(unicode.ToUpper(r)) + s[n:]
}

// MARK: Kiro CLI

var (
	ansiRe   = regexp2.MustCompile(`\x1B\[[0-9;?]*[A-Za-z]|\x1B\][^\x07]*\x07`, regexp2.None)
	resetRe  = regexp2.MustCompile(`resets on (\d{4}-\d{2}-\d{2}|\d{2}/\d{2})`, regexp2.None)
	planRe   = regexp2.MustCompile(`\b(KIRO(?:[ \t]+[A-Z]+)+)\b`, regexp2.None)
	barRe    = regexp2.MustCompile(`█+\s*(\d+(?:\.\d+)?)\s*%`, regexp2.None)
	creditRe = regexp2.MustCompile(`\((\d+(?:\.\d+)?)\s+of\s+(\d+(?:\.\d+)?)\s+covered`, regexp2.None)
)

// group is the text of a pattern's first group at its first match, nil for no match.
func group(re *regexp2.Regexp, text string, n int) *string {
	m, _ := re.FindStringMatch(text)
	if m == nil {
		return nil
	}
	s := m.GroupByNumber(n).String()
	return &s
}

func stripANSI(s string) string {
	out, err := ansiRe.Replace(s, "", -1, -1)
	if err != nil {
		return s
	}
	return out
}

// numOfText parses a finite, nonnegative amount. Kiro's numeric report uses ASCII digits.
func numOfText(s string) (float64, bool) {
	for i := 0; i < len(s); i++ {
		if s[i] >= 0x80 {
			return 0, false
		}
	}
	f, err := strconv.ParseFloat(s, 64)
	if err != nil || !validCreditAmount(f) {
		return 0, false
	}
	return f, true
}

// ParseKiro reads the report, a box: "████ 42% (resets on 10/01)" and "(21.00 of 50
// covered in plan)". The bar's percentage is the share used; the credit line is the
// fallback when a release drops the bar.
func ParseKiro(output string) Reading {
	text := stripANSI(output)
	lower := strings.ToLower(text)
	if strings.Contains(lower, "not logged in") || strings.Contains(lower, "login required") || strings.Contains(lower, "kiro-cli login") {
		return Fail("Run “kiro-cli login” first.")
	}
	if strings.Contains(lower, "could not retrieve usage") {
		return Fail("Kiro couldn’t retrieve usage right now.")
	}

	resetText, planText := "", ""
	if r := group(resetRe, text, 1); r != nil {
		resetText = " · resets " + *r
	}
	if p := group(planRe, text, 1); p != nil {
		planText = strings.TrimSpace(*p) + " · "
	}

	var used *float64
	detail := ""
	var remaining Detail
	hasRemaining := false
	if m, _ := creditRe.FindStringMatch(text); m != nil {
		u, ok1 := numOfText(m.GroupByNumber(1).String())
		l, ok2 := numOfText(m.GroupByNumber(2).String())
		if ok1 && ok2 && l > 0 {
			detail = fmt.Sprintf("%s of %s credits", Custom(u, 2), Custom(l, 2))
			p := u / l * 100
			used = &p
			if d, ok := creditsRemainingDetail("Plan", l-u); ok {
				remaining, hasRemaining = d, true
			}
		}
	}
	if b := group(barRe, text, 1); b != nil {
		if p, ok := numOfText(*b); ok {
			used = &p
		}
	}
	if used == nil {
		return Fail("Couldn’t read kiro-cli’s usage report.")
	}
	if detail == "" {
		detail = Custom(*used, 0) + "% used"
	}
	r := newReading(min(max(*used, 0), 100), planText+detail+resetText)
	r.Plan = strings.TrimSuffix(planText, " · ")
	r.Summary = detail
	r.ResetLabel = strings.TrimPrefix(resetText, " · resets ")
	r.Details = []Detail{{Label: "Credits", Value: detail, ResetText: r.ResetLabel}}
	if hasRemaining {
		r.Details = append(r.Details, remaining)
	}
	return r
}

// KiroUsage is the raw numbers of kiro-cli's report, which ParseKiro boils down to a
// percent: what the daily credits are made from. Reset is the text as printed ("10/01" or
// "2026-10-01"), the next reset.
type KiroUsage struct {
	Used, Limit float64
	Plan, Reset *string
}

// ParseKiroUsage is the credit line, the plan and the reset of the same report, or false
// when there is no "X of Y covered" (a release that drops it, a failure) or the plan has
// no credits.
func ParseKiroUsage(output string) (KiroUsage, bool) {
	text := stripANSI(output)
	m, _ := creditRe.FindStringMatch(text)
	if m == nil {
		return KiroUsage{}, false
	}
	used, ok1 := numOfText(m.GroupByNumber(1).String())
	limit, ok2 := numOfText(m.GroupByNumber(2).String())
	if !ok1 || !ok2 || limit <= 0 {
		return KiroUsage{}, false
	}
	u := KiroUsage{Used: used, Limit: limit, Reset: group(resetRe, text, 1)}
	if p := group(planRe, text, 1); p != nil {
		t := strings.TrimSpace(*p)
		u.Plan = &t
	}
	return u, true
}

// MARK: Codex

// ParseCodexLine reads one token_count event from a Codex session log. Its rate_limits
// carry the five-hour window (primary) and the weekly one (secondary). The notch shows
// whichever is closer to the limit; a window whose reset has passed since the snapshot
// counts as empty again.
func ParseCodexLine(line string, now time.Time) (Reading, bool) {
	root, ok := parse(line)
	if !ok {
		return Reading{}, false
	}
	payload, ok := objOf(root, "payload")
	if !ok {
		return Reading{}, false
	}
	limits, ok := objOf(payload, "rate_limits")
	if !ok {
		return Reading{}, false
	}
	at := now
	if ts := strOf(root, "timestamp"); ts != nil {
		if t, ok := ParseTime(*ts); ok {
			at = t
		}
	}

	type window struct {
		used  float64
		label string
		reset *time.Time
	}
	// Each window, or none; false when the C# would have thrown (and the line is skipped).
	read := func(name, fallback string) (w *window, ok bool) {
		o, has := objOf(limits, name)
		if !has {
			return nil, true
		}
		usedP := numOf(o, "used_percent")
		if usedP == nil {
			return nil, true
		}
		used := *usedP
		var reset *time.Time
		if epoch := numOf(o, "resets_at"); epoch != nil {
			t, ok := fromUnixSecs(*epoch)
			if !ok {
				return nil, false
			}
			reset = &t
		} else if secs := numOf(o, "resets_in_seconds"); secs != nil {
			ms := math.Round(*secs * 1000)
			if math.IsInf(ms, 0) || math.IsNaN(ms) || math.Abs(ms) > 3.2e14 {
				return nil, false
			}
			t := at.Add(time.Duration(int64(ms)) * time.Millisecond)
			reset = &t
		}
		if reset != nil && !reset.After(now) {
			used = 0
		}
		mins := 0.0
		if m := numOf(o, "window_minutes"); m != nil {
			mins = *m
		}
		return &window{min(max(used, 0), 100), codexWindowLabel(mins, fallback), reset}, true
	}

	var windows []window
	var reset5h time.Time
	for _, w := range [][2]string{{"primary", "5h"}, {"secondary", "week"}} {
		got, ok := read(w[0], w[1])
		if !ok {
			return Reading{}, false
		}
		if got != nil {
			// Only a primary window labelled "5h" marks the five-hour rolling
			// reset; any other label ("2h", "45.5m") is a different window, and a
			// reset already passed counts as none.
			if w[0] == "primary" && got.label == "5h" && got.reset != nil && got.reset.After(now) {
				reset5h = *got.reset
			}
			windows = append(windows, *got)
		}
	}
	if len(windows) == 0 {
		return Reading{}, false
	}
	parts := make([]string, len(windows))
	top := math.Inf(-1)
	for i, w := range windows {
		parts[i] = fmt.Sprintf("%s %s%%", w.label, Custom(w.used, 0))
		top = max(top, w.used)
	}
	detail := strings.Join(parts, " · ") + " · as of " + FormatLocal(at, "d MMM HH:mm")
	// The primary reset rides along so the pill can say when the 5h window
	// lifts; an expired or missing reset leaves Detail exactly as before.
	if resetUnix, ok := CodexPrimaryReset(line, now); ok {
		detail += " · resets " + FormatLocal(time.Unix(resetUnix, 0).UTC(), "HH:mm")
	}
	r := newReading(top, detail)
	r.Reset5h = reset5h
	if ts := strOf(root, "timestamp"); ts != nil {
		if observed, ok := ParseTime(*ts); ok {
			r.ObservedAt = observed
		}
	}
	for _, w := range windows {
		r.Windows = append(r.Windows, Window{Label: w.label, Used: w.used})
		r.Details = append(r.Details, percentDetail(w.label, w.used, w.reset))
	}
	return r, true
}

// codexWindowLabel names a Codex window from its minutes. The live usage endpoint
// reports seconds and the rollout snapshot minutes; both converge here.
func codexWindowLabel(mins float64, fallback string) string {
	switch {
	case mins >= 10000:
		return "week"
	case mins >= 60:
		return core.DotnetDouble(math.RoundToEven(mins/60)) + "h"
	case mins > 0:
		return core.DotnetDouble(mins) + "m"
	default:
		return fallback
	}
}

// ParseCodexUsage reads the account usage the Codex CLI shows: /backend-api/wham/usage
// answers with the same primary (5h) and secondary (week) windows the CLI renders, plus
// credits. Live values are used instead of the rollout snapshot because Codex 0.169
// writes rate_limits only after a turn, so a fresh session can show yesterday's limits.
func ParseCodexUsage(text string, now time.Time) (Reading, bool) {
	root, ok := parse(text)
	if !ok {
		return Reading{}, false
	}
	limits, ok := objOf(root, "rate_limit")
	if !ok {
		return Reading{}, false
	}
	type window struct {
		used  float64
		label string
		reset *time.Time
	}
	read := func(name, fallback string) (*window, bool) {
		o, has := objOf(limits, name)
		if !has {
			return nil, true
		}
		usedP := numOf(o, "used_percent")
		if usedP == nil {
			return nil, true
		}
		var reset *time.Time
		if epoch := numOf(o, "reset_at"); epoch != nil {
			t, ok := fromUnixSecs(*epoch)
			if !ok {
				return nil, false
			}
			reset = &t
		}
		mins := 0.0
		if secs := numOf(o, "limit_window_seconds"); secs != nil {
			mins = *secs / 60
		}
		return &window{min(max(*usedP, 0), 100), codexWindowLabel(mins, fallback), reset}, true
	}
	var windows []window
	var reset5h time.Time
	for _, w := range [][2]string{{"primary_window", "5h"}, {"secondary_window", "week"}} {
		got, ok := read(w[0], w[1])
		if !ok {
			return Reading{}, false
		}
		if got != nil {
			if w[0] == "primary_window" && got.label == "5h" && got.reset != nil && got.reset.After(now) {
				reset5h = *got.reset
			}
			windows = append(windows, *got)
		}
	}
	if len(windows) == 0 {
		return Reading{}, false
	}
	parts := make([]string, len(windows))
	top := math.Inf(-1)
	for i, w := range windows {
		parts[i] = fmt.Sprintf("%s %s%%", w.label, Custom(w.used, 0))
		top = max(top, w.used)
	}
	detail := strings.Join(parts, " · ") + " · as of " + FormatLocal(now, "d MMM HH:mm")
	if !reset5h.IsZero() {
		detail += " · resets " + FormatLocal(reset5h, "HH:mm")
	}
	r := newReading(top, detail)
	r.Reset5h = reset5h
	r.ObservedAt = now
	for _, w := range windows {
		r.Windows = append(r.Windows, Window{Label: w.label, Used: w.used})
		r.Details = append(r.Details, percentDetail(w.label, w.used, w.reset))
	}
	// The live endpoint reports the purchased credit balance the Codex CLI shows
	// under its weekly limit. A rollout snapshot has no credits, so this row is
	// absent on the offline fallback.
	if c, ok := objOf(root, "credits"); ok {
		if has, found := c.Get("has_credits"); found {
			if on, err := has.Bool(); err == nil && on {
				if balance := strOf(c, "balance"); balance != nil {
					if n, err := strconv.ParseFloat(*balance, 64); err == nil && validCreditAmount(n) {
						value := *balance
						if n == 0 {
							value = "0"
						}
						r.Details = append(r.Details, Detail{Label: "Credits", Value: value})
					}
				}
			}
		}
	}
	return r, true
}

// ParseCodexResetCredits reads the banked-reset inventory the Codex usage page
// shows. Only the available count is needed; expired, redeemed, or unsupported
// credits never reach the widget.
func ParseCodexResetCredits(text string) (int, bool) {
	root, ok := parse(text)
	if !ok {
		return 0, false
	}
	count := numOf(root, "available_count")
	if count == nil || *count < 0 || math.Trunc(*count) != *count {
		return 0, false
	}
	return int(*count), true
}

// CodexPrimaryReset is the primary window's reset as unix seconds, sharing
// ParseCodexLine's resets_at/resets_in_seconds and expiry rules so the Detail
// tail and later callers never disagree on what counts as usable.
func CodexPrimaryReset(line string, now time.Time) (int64, bool) {
	root, ok := parse(line)
	if !ok {
		return 0, false
	}
	payload, ok := objOf(root, "payload")
	if !ok {
		return 0, false
	}
	limits, ok := objOf(payload, "rate_limits")
	if !ok {
		return 0, false
	}
	primary, ok := objOf(limits, "primary")
	if !ok {
		return 0, false
	}
	at := now
	if ts := strOf(root, "timestamp"); ts != nil {
		if t, ok := ParseTime(*ts); ok {
			at = t
		}
	}
	var reset time.Time
	if epoch := numOf(primary, "resets_at"); epoch != nil {
		t, ok := fromUnixSecs(*epoch)
		if !ok {
			return 0, false
		}
		reset = t
	} else if secs := numOf(primary, "resets_in_seconds"); secs != nil {
		ms := math.Round(*secs * 1000)
		if math.IsInf(ms, 0) || math.IsNaN(ms) || math.Abs(ms) > 3.2e14 {
			return 0, false
		}
		reset = at.Add(time.Duration(int64(ms)) * time.Millisecond)
	} else {
		return 0, false
	}
	// Same expired rule as ParseCodexLine: a reset at or before now is empty.
	if !reset.After(now) {
		return 0, false
	}
	return reset.Unix(), true
}

// CleanToken is trimmed of white space, then of quotes; false when nothing is left.
func CleanToken(s string) (string, bool) {
	s = strings.Trim(strings.TrimSpace(s), `"`)
	return s, s != ""
}

// MARK: Claude Code

// SignIn is Claude Code's sign-in from .credentials.json: {"claudeAiOauth":
// {"accessToken", "expiresAt" (ms), "subscriptionType"}}.
type SignIn struct {
	Token   *string
	Expires *time.Time
	Plan    *string
}

func ClaudeSignIn(text string) SignIn {
	root, ok := parse(text)
	if !ok {
		return SignIn{}
	}
	o, ok := objOf(root, "claudeAiOauth")
	if !ok {
		return SignIn{}
	}
	s := SignIn{Plan: strOf(o, "subscriptionType")}
	if t := strOf(o, "accessToken"); t != nil && *t != "" {
		s.Token = t
	}
	if ms := numOf(o, "expiresAt"); ms != nil {
		t, ok := fromUnixMs(*ms)
		if !ok {
			return SignIn{}
		}
		s.Expires = &t
	}
	return s
}

// ParseClaudeUsage reads the usage answer: five_hour and seven_day, each a utilization in
// percent and an ISO resets_at (null while the window hasn't begun). The notch shows
// whichever is closer to the limit, as it does for Codex.
func ParseClaudeUsage(text string, plan *string, now time.Time) Reading {
	return parseClaudeUsage(text, plan, now, true)
}

func parseClaudeUsage(text string, plan *string, now time.Time, includeFable bool) Reading {
	root, ok := parse(text)
	if !ok {
		return Fail("Anthropic’s answer couldn’t be read.")
	}
	return parseClaudeUsageFrom(root, plan, now, includeFable)
}

func parseClaudeUsageAndReset(text string, plan *string, now time.Time) (Reading, ResetCredits) {
	unavailable := ResetCredits{Status: ResetCreditsUnavailable}
	root, ok := parse(text)
	if !ok {
		return Fail("Anthropic’s answer couldn’t be read."), unavailable
	}
	return parseClaudeUsageFrom(root, plan, now, true), parseClaudeResetCreditsFrom(root, now)
}

func parseClaudeUsageFrom(root core.JSON, plan *string, now time.Time, includeFable bool) Reading {
	type window struct {
		used  float64
		label string
		reset *time.Time
	}
	var windows []window
	var reset5h time.Time
	for _, w := range [][2]string{{"five_hour", "5h"}, {"seven_day", "week"}} {
		o, ok := objOf(root, w[0])
		if !ok {
			continue
		}
		u := numOf(o, "utilization")
		if u == nil {
			continue
		}
		used := *u
		var reset *time.Time
		if r := strOf(o, "resets_at"); r != nil {
			if t, ok := ParseTime(*r); ok {
				reset = &t
			}
		}
		if reset != nil && !reset.After(now) {
			used = 0
			reset = nil
		}
		// The 5h instant is kept no matter which window ends up on top: Detail
		// shows the fuller window's reset, so the pill needs its own copy.
		if w[0] == "five_hour" && reset != nil && reset.After(now) {
			reset5h = *reset
		}
		windows = append(windows, window{min(max(used, 0), 100), w[1], reset})
	}
	if len(windows) == 0 {
		return Fail("Anthropic didn’t report plan usage.")
	}
	// MaxBy: the first of equals, preferring an active reset when both are equal.
	top := windows[0]
	for _, w := range windows[1:] {
		if w.used > top.used || (w.used == top.used && top.reset == nil && w.reset != nil) {
			top = w
		}
	}
	planText := ""
	if plan != nil && *plan != "" {
		planText = capital(*plan) + " · "
	}
	resetText := ""
	if top.reset != nil {
		shown := FormatLocal(*top.reset, "d MMM HH:mm")
		if sameLocalDay(*top.reset, now) {
			shown = FormatLocal(*top.reset, "HH:mm")
		}
		resetText = " · resets " + shown
	}
	parts := make([]string, len(windows))
	for i, w := range windows {
		parts[i] = fmt.Sprintf("%s %s%%", w.label, Custom(w.used, 0))
	}
	r := newReading(top.used, planText+strings.Join(parts, " · ")+resetText)
	r.Reset5h = reset5h
	r.Plan = strings.TrimSuffix(planText, " · ")
	for _, w := range windows {
		r.Windows = append(r.Windows, Window{Label: w.label, Used: w.used})
		r.Details = append(r.Details, percentDetail(w.label, w.used, w.reset))
	}
	if includeFable {
		if detail, ok := claudeFableUsageFromLimits(root, now); ok {
			r.Details = append(r.Details, detail)
		}
	}
	return r
}

func claudeFableUsageFromLimits(root core.JSON, now time.Time) (Detail, bool) {
	limits, found := root.Get("limits")
	if !found {
		return Detail{}, false
	}
	items, err := limits.Items()
	if err != nil {
		return Detail{}, false
	}
	var detail Detail
	matches := 0
	for _, limit := range items {
		if kind := strOf(limit, "kind"); kind == nil || *kind != "weekly_scoped" {
			continue
		}
		if group := strOf(limit, "group"); group != nil && *group != "weekly" {
			continue
		}
		scope, ok := objOf(limit, "scope")
		if !ok {
			continue
		}
		model, ok := objOf(scope, "model")
		if !ok {
			continue
		}
		name := strOf(model, "display_name")
		if name == nil || *name != "Fable" {
			continue
		}
		percent := numOf(limit, "percent")
		if percent == nil || math.IsNaN(*percent) || math.IsInf(*percent, 0) || *percent < 0 || *percent > 100 {
			return Detail{}, false
		}
		var reset time.Time
		if value, found := limit.Get("resets_at"); found && !value.IsNull() {
			resetText, ok := value.AsStr()
			if !ok {
				return Detail{}, false
			}
			reset, ok = ParseTime(resetText)
			if !ok || !reset.After(now) {
				return Detail{}, false
			}
		}
		matches++
		if matches > 1 {
			return Detail{}, false
		}
		detail = Detail{Label: "Weekly · Fable", Value: Custom(*percent, 0) + "% used", ResetAt: reset}
	}
	return detail, matches == 1
}

// ParseClaudeResetGrants preserves the legacy total for callers that need only a count.
func ParseClaudeResetGrants(text string, now time.Time) (int, bool) {
	credits := ParseClaudeResetCredits(text, now)
	if credits.Status != ResetCreditsAvailable {
		return 0, false
	}
	total := 0
	for _, grant := range credits.Grants {
		if grant.Count > int(^uint(0)>>1)-total {
			return 0, false
		}
		total += grant.Count
	}
	return total, true
}

// ParseClaudeResetCredits keeps each eligible grant separate so expiry stays truthful.
func ParseClaudeResetCredits(text string, now time.Time) ResetCredits {
	root, ok := parse(text)
	if !ok {
		return ResetCredits{Status: ResetCreditsUnavailable}
	}
	return parseClaudeResetCreditsFrom(root, now)
}

func parseClaudeResetCreditsFrom(root core.JSON, now time.Time) ResetCredits {
	unavailable := ResetCredits{Status: ResetCreditsUnavailable}
	cedar, ok := objOf(root, "cedar_ember")
	if !ok {
		return unavailable
	}
	eligibleValue, found := cedar.Get("eligible")
	if !found {
		return unavailable
	}
	eligible, err := eligibleValue.Bool()
	if err != nil {
		return unavailable
	}
	if !eligible {
		return ResetCredits{Status: ResetCreditsUnsupported}
	}
	credits := ResetCredits{Status: ResetCreditsAvailable, Grants: []ResetCreditGrant{}}
	grants, found := cedar.Get("grants")
	if !found {
		return unavailable
	}
	items, err := grants.Items()
	if err != nil {
		return unavailable
	}
	total := 0
	maxInt := int(^uint(0) >> 1)
	for _, grant := range items {
		left := numOf(grant, "resets_left")
		if left == nil || math.IsNaN(*left) || math.IsInf(*left, 0) ||
			*left < 0 || math.Trunc(*left) != *left ||
			*left >= math.Ldexp(1, strconv.IntSize-1) {
			return unavailable
		}
		count := int(*left)
		if count == 0 {
			continue
		}
		if paused, found := grant.Get("paused"); found {
			on, err := paused.Bool()
			if err != nil {
				return unavailable
			}
			if on {
				continue
			}
		}
		usable, found := grant.Get("usable_now")
		if !found {
			return unavailable
		}
		on, err := usable.Bool()
		if err != nil {
			return unavailable
		}
		if !on {
			continue
		}
		var startsAt time.Time
		if start, found := grant.Get("starts_at"); found && !start.IsNull() {
			stamp, ok := start.AsStr()
			if !ok {
				return unavailable
			}
			startsAt, ok = ParseTime(stamp)
			if !ok {
				return unavailable
			}
		}
		var expiresAt time.Time
		if end, found := grant.Get("ends_at"); found && !end.IsNull() {
			stamp, ok := end.AsStr()
			if !ok {
				return unavailable
			}
			expiresAt, ok = ParseTime(stamp)
			if !ok {
				return unavailable
			}
		}
		if !startsAt.IsZero() && !expiresAt.IsZero() && !startsAt.Before(expiresAt) {
			return unavailable
		}
		if (!startsAt.IsZero() && startsAt.After(now)) || (!expiresAt.IsZero() && !expiresAt.After(now)) {
			continue
		}
		if count > maxInt-total {
			return unavailable
		}
		total += count
		credits.Grants = append(credits.Grants, ResetCreditGrant{
			Kind:      claudeResetCreditKind(grant),
			Count:     count,
			ExpiresAt: expiresAt.UTC(),
		})
	}
	return credits
}

func claudeResetCreditKind(grant core.JSON) ResetCreditKind {
	if value, found := grant.Get("gives_back_weekly"); found {
		givesBack, err := value.Bool()
		if err != nil || givesBack {
			return ResetCreditUnknown
		}
	}
	if kind := strOf(grant, "type"); kind != nil {
		switch *kind {
		case "session":
			return ResetCreditSession
		case "weekly":
			return ResetCreditWeekly
		case "full":
			return ResetCreditFull
		}
	}
	clears, found := grant.Get("clears")
	if !found {
		return ResetCreditUnknown
	}
	items, err := clears.Items()
	if err != nil || len(items) == 0 {
		return ResetCreditUnknown
	}
	fiveHour, sevenDay := false, false
	for _, item := range items {
		value, ok := item.AsStr()
		if !ok {
			return ResetCreditUnknown
		}
		switch value {
		case "five_hour":
			fiveHour = true
		case "seven_day":
			sevenDay = true
		default:
			return ResetCreditUnknown
		}
	}
	switch {
	case fiveHour && sevenDay:
		return ResetCreditFull
	case fiveHour:
		return ResetCreditSession
	case sevenDay:
		return ResetCreditWeekly
	default:
		return ResetCreditUnknown
	}
}

// ClaudeFiveHourReset is the five_hour window's resets_at as unix seconds, for
// callers that need the instant without the full Reading. An already-passed
// reset counts as empty, matching ParseClaudeUsage.
func ClaudeFiveHourReset(text string) (int64, bool) {
	root, ok := parse(text)
	if !ok {
		return 0, false
	}
	five, ok := objOf(root, "five_hour")
	if !ok {
		return 0, false
	}
	s := strOf(five, "resets_at")
	if s == nil {
		return 0, false
	}
	t, ok := ParseTime(*s)
	if !ok {
		return 0, false
	}
	if !t.After(time.Now().UTC()) {
		return 0, false
	}
	return t.Unix(), true
}
