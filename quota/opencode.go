package quota

import (
	"fmt"
	"io"
	"os"
	"strings"
	"time"

	"agent-quota/internal/core"
	"agent-quota/internal/proc"
)

// ParseOpenCodeUsage reads `opencode api GET /api/experimental/usage/limits`: the
// answer's "data" holds the workspace and the Go plan's rolling, weekly and monthly
// windows. Each window's percent is already the share used; its resetsAt is epoch
// milliseconds. A window whose reset has passed counts as empty again, as Codex's and
// Claude's do, because the server still reports the old window until its next answer.
func ParseOpenCodeUsage(text string, now time.Time) Reading {
	root, ok := parse(text)
	if !ok {
		return Fail("OpenCode’s answer couldn’t be read.")
	}
	data, ok := objOf(root, "data")
	if !ok {
		return Fail("This OpenCode workspace has no Go plan.")
	}
	goPlan, ok := objOf(data, "go")
	if !ok {
		return Fail("This OpenCode workspace has no Go plan.")
	}
	plan := ""
	if workspace, ok := objOf(data, "workspace"); ok {
		if name := strOf(workspace, "name"); name != nil {
			plan = strings.TrimSpace(*name)
		}
	}

	type window struct {
		used    float64
		label   string
		reset   *time.Time
		limited bool
	}
	var windows []window
	var reset5h time.Time
	for _, w := range [][2]string{{"rolling", "5h"}, {"weekly", "week"}, {"monthly", "month"}} {
		o, ok := objOf(goPlan, w[0])
		if !ok {
			continue
		}
		pct := numOf(o, "percent")
		if pct == nil {
			continue
		}
		used := min(max(*pct, 0), 100)
		var reset *time.Time
		if epoch := numOf(o, "resetsAt"); epoch != nil {
			if t, ok := fromUnixMs(*epoch); ok {
				reset = &t
			}
		}
		if reset != nil && !reset.After(now) {
			used = 0
			reset = nil
		}
		// The 5h instant is kept whichever window tops the ring, so the pill never
		// shows the weekly reset as the one that lifts the rolling window.
		if w[0] == "rolling" && reset != nil {
			reset5h = *reset
		}
		limited := false
		if value, ok := o.Get("limited"); ok {
			if on, err := value.Bool(); err == nil {
				limited = on
			}
		}
		windows = append(windows, window{used, w[1], reset, limited})
	}
	if len(windows) == 0 {
		return Fail("This OpenCode workspace has no Go plan.")
	}
	// MaxBy: the first of equals, preferring an active reset when both are equal.
	top := windows[0]
	limitReached := false
	for _, w := range windows {
		if w.used > top.used || (w.used == top.used && top.reset == nil && w.reset != nil) {
			top = w
		}
		limitReached = limitReached || w.limited
	}
	parts := make([]string, len(windows))
	for i, w := range windows {
		parts[i] = fmt.Sprintf("%s %s%%", w.label, Custom(w.used, 0))
	}
	detail := ""
	if plan != "" {
		detail = plan + " · "
	}
	detail += strings.Join(parts, " · ")
	if top.reset != nil {
		shown := FormatLocal(*top.reset, "d MMM HH:mm")
		if sameLocalDay(*top.reset, now) {
			shown = FormatLocal(*top.reset, "HH:mm")
		}
		detail += " · resets " + shown
	}
	if limitReached {
		detail += " · limit reached"
	}
	r := newReading(top.used, detail)
	r.Reset5h = reset5h
	r.Plan = plan
	r.ObservedAt = now
	for _, w := range windows {
		r.Windows = append(r.Windows, Window{Label: w.label, Used: w.used})
		r.Details = append(r.Details, percentDetail(w.label, w.used, w.reset))
	}
	return r
}

// OpenCode reads the Go plan's limits from the local OpenCode server. The CLI owns the
// sign-in and answers in about a second; the reader starts it rather than the server so
// a machine with no running instance still reports Failed with a reason.
func OpenCode(now time.Time) Reading { return OpenCodeWith(proc.Find("opencode"), now) }

// OpenCodeWith runs the given opencode binary (a fake one in tests).
func OpenCodeWith(exe string, now time.Time) Reading {
	if exe == "" {
		return Fail("OpenCode isn’t installed or isn’t on PATH.")
	}
	text, failed := opencodeOutput(exe, 20*time.Second)
	if failed != nil {
		return *failed
	}
	// Parse first: a readable answer wins even when a window value happens to
	// contain the digits of an auth error, so only a failed parse consults the
	// CLI's own sign-in wording.
	answer := ParseOpenCodeUsage(opencodeJSON(text), now)
	if answer.OK() {
		return answer
	}
	lower := strings.ToLower(text)
	if strings.Contains(lower, "sign in") || strings.Contains(lower, "not authenticated") ||
		strings.Contains(lower, "unauthorized") || strings.Contains(lower, "401") {
		return Fail("Sign in to OpenCode first.")
	}
	return answer
}

// opencodeJSON trims a warning the CLI printed on stderr around the answer, so a
// diagnostic never turns a readable usage report into "couldn’t be read".
func opencodeJSON(text string) string {
	i, j := strings.IndexByte(text, '{'), strings.LastIndexByte(text, '}')
	if i >= 0 && j > i {
		return text[i : j+1]
	}
	return text
}

func opencodeOutput(exe string, limit time.Duration) (string, *Reading) {
	g, err := proc.Spawn(proc.Hidden(exe, "api", "GET", "/api/experimental/usage/limits"))
	if err != nil {
		r := Fail(fmt.Sprintf("opencode failed: %v", err))
		return "", &r
	}
	defer g.Close()
	start := time.Now()
	stdin, stdout, stderr := g.TakePipes()
	if stdin != nil {
		stdin.Close()
	}
	type piece struct {
		i int
		s string
	}
	ch := make(chan piece, 2)
	for i, p := range [2]*os.File{stdout, stderr} {
		go func() {
			var b []byte
			if p != nil {
				b, _ = io.ReadAll(p)
				p.Close()
			}
			ch <- piece{i, core.Lossy(b)}
		}()
	}
	timedOut := func() (string, *Reading) {
		g.Kill()
		r := Fail("opencode api didn’t answer in time.")
		return "", &r
	}
	if _, ok := g.WaitTimeout(limit); !ok {
		return timedOut()
	}
	var out [2]string
	for range 2 {
		select {
		case x := <-ch:
			out[x.i] = x.s
		case <-time.After(max(limit-time.Since(start), 0)):
			return timedOut()
		}
	}
	return out[0] + "\n" + out[1], nil
}
