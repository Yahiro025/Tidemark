package quota

// Open Design ships its own Vela CLI with the desktop app. `vela billing preflight`
// reports the workspace's Coding Plan windows in credits; the reader uses the same
// command and the app's signed-in profile, read-only. The CLI is not on PATH, so the
// bundled executable and the workspace id from Open Design's diagnostics are used.

import (
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"time"

	"agent-quota/internal/core"
	"agent-quota/internal/proc"
)

const openDesignVelaPattern = "launcher/channels/*/namespaces/*/versions/*/payload/resources/open-design/bin/vela.exe"
const openDesignEvidencePattern = "namespaces/*/data/diagnostics/environment-evidence.json"

// OpenDesignVela is the vela.exe bundled with the installed Open Design app.
func OpenDesignVela() string {
	base := filepath.Join(core.AppData(), "Open Design")
	matches, _ := filepath.Glob(filepath.Join(base, openDesignVelaPattern))
	var newest string
	var newestAt time.Time
	for _, path := range matches {
		st, err := os.Stat(path)
		if err != nil || !st.Mode().IsRegular() {
			continue
		}
		if newest == "" || st.ModTime().After(newestAt) {
			newest, newestAt = path, st.ModTime()
		}
	}
	return newest
}

// OpenDesignWorkspaceID is the workspace the app last reported to its diagnostics.
func OpenDesignWorkspaceID() string {
	base := filepath.Join(core.AppData(), "Open Design")
	matches, _ := filepath.Glob(filepath.Join(base, openDesignEvidencePattern))
	sort.Slice(matches, func(i, j int) bool {
		si, _ := os.Stat(matches[i])
		sj, _ := os.Stat(matches[j])
		if si == nil || sj == nil {
			return matches[i] > matches[j]
		}
		return si.ModTime().After(sj.ModTime())
	})
	for _, path := range matches {
		b, err := core.ReadFile(path)
		if err != nil {
			continue
		}
		var evidence struct {
			Context struct {
				WorkspaceID string `json:"workspaceId"`
			} `json:"context"`
			Directory struct {
				Items []struct {
					WorkspaceID string `json:"workspaceId"`
				} `json:"items"`
			} `json:"directory"`
		}
		if json.Unmarshal(b, &evidence) != nil {
			continue
		}
		if id := strings.TrimSpace(evidence.Context.WorkspaceID); id != "" {
			return id
		}
		for _, item := range evidence.Directory.Items {
			if id := strings.TrimSpace(item.WorkspaceID); id != "" {
				return id
			}
		}
	}
	return ""
}

func OpenDesign(now time.Time) Reading {
	exe := OpenDesignVela()
	if exe == "" {
		return Fail("Open Design isn’t installed.")
	}
	workspace := OpenDesignWorkspaceID()
	if workspace == "" {
		return Fail("Open Design has no workspace yet — open it once.")
	}
	args := []string{"billing", "preflight", "--workspace-id", workspace, "--format", "json"}
	out, stderr, code, timedOut, ok := openDesignRun(exe, args, 20*time.Second)
	if !ok {
		return Fail("Open Design’s billing check couldn’t start.")
	}
	if timedOut {
		return Fail("Open Design’s billing check didn’t answer in time.")
	}
	if r, parsed := ParseOpenDesignBilling(out, now); parsed {
		return r
	}
	lower := strings.ToLower(stderr)
	switch {
	case strings.Contains(lower, "401"), strings.Contains(lower, "403"),
		strings.Contains(lower, "unauthor"), strings.Contains(lower, "not authenticated"),
		strings.Contains(lower, "login"), strings.Contains(lower, "sign in"):
		return Fail("Sign in to Open Design first.")
	case code != 0:
		return Fail("Open Design’s billing command failed.")
	}
	return Fail("Open Design didn’t return a coding plan.")
}

func openDesignRun(exe string, args []string, limit time.Duration) (stdout, stderr string, code int, timedOut, ok bool) {
	g, err := proc.Spawn(proc.Hidden(exe, args...))
	if err != nil {
		return "", "", 0, false, false
	}
	defer g.Close()
	stdin, out, errOut := g.TakePipes()
	if stdin != nil {
		stdin.Close()
	}
	type piece struct {
		i int
		s string
	}
	ch := make(chan piece, 2)
	for i, p := range [2]*os.File{out, errOut} {
		go func() {
			var b []byte
			if p != nil {
				b, _ = io.ReadAll(p)
				p.Close()
			}
			ch <- piece{i, core.Lossy(b)}
		}()
	}
	start := time.Now()
	code, exited := g.WaitTimeout(limit)
	if !exited {
		g.Kill()
		code, _ = g.WaitTimeout(2 * time.Second)
	}
	var pieces [2]string
	for range 2 {
		select {
		case p := <-ch:
			pieces[p.i] = p.s
		case <-time.After(max(limit-time.Since(start), 0)):
			return pieces[0], pieces[1], code, true, true
		}
	}
	return pieces[0], pieces[1], code, !exited, true
}

// ParseOpenDesignBilling reads the Coding Plan preflight response. Each window reports
// credits, so the percentage is used/limit rather than a preset plan share.
func ParseOpenDesignBilling(text string, now time.Time) (Reading, bool) {
	var raw struct {
		GeneratedAt string `json:"generatedAt"`
		CodingPlan  struct {
			Eligible bool   `json:"eligible"`
			Tier     string `json:"tier"`
			Windows  []struct {
				DurationSeconds  int64  `json:"durationSeconds"`
				UsedCredits      string `json:"usedCredits"`
				LimitCredits     string `json:"limitCredits"`
				RemainingCredits string `json:"remainingCredits"`
				ResetsAt         string `json:"resetsAt"`
			} `json:"windows"`
		} `json:"codingPlan"`
	}
	if json.Unmarshal([]byte(text), &raw) != nil || !raw.CodingPlan.Eligible || len(raw.CodingPlan.Windows) == 0 {
		return Reading{}, false
	}
	at := now
	if raw.GeneratedAt != "" {
		if t, ok := ParseTime(raw.GeneratedAt); ok {
			at = t
		}
	}
	type window struct {
		used      float64
		label     string
		reset     *time.Time
		remaining *float64
	}
	var windows []window
	var reset5h time.Time
	for _, w := range raw.CodingPlan.Windows {
		limit, err := strconv.ParseFloat(strings.TrimSpace(w.LimitCredits), 64)
		if err != nil || !validCreditAmount(limit) || limit <= 0 {
			continue
		}
		remainingValue, remainingErr := strconv.ParseFloat(strings.TrimSpace(w.RemainingCredits), 64)
		var remaining *float64
		if remainingErr == nil && validCreditAmount(remainingValue) {
			remaining = &remainingValue
		}
		used, usedErr := strconv.ParseFloat(strings.TrimSpace(w.UsedCredits), 64)
		if usedErr != nil || !validCreditAmount(used) {
			if remaining == nil || *remaining > limit {
				continue
			}
			used = limit - *remaining
		}
		if !validCreditAmount(used) {
			continue
		}
		if remaining == nil && used <= limit {
			balance := limit - used
			remaining = &balance
		}
		used = min(max(used/limit*100, 0), 100)
		label := codexWindowLabel(float64(w.DurationSeconds)/60, "window")
		var reset *time.Time
		if w.ResetsAt != "" {
			if t, ok := ParseTime(w.ResetsAt); ok {
				reset = &t
				if label == "5h" && t.After(now) {
					reset5h = t
				}
			}
		}
		windows = append(windows, window{used: used, label: label, reset: reset, remaining: remaining})
	}
	if len(windows) == 0 {
		return Reading{}, false
	}
	parts := make([]string, len(windows))
	top := 0.0
	for i, w := range windows {
		parts[i] = fmt.Sprintf("%s %s%%", w.label, Custom(w.used, 0))
		top = max(top, w.used)
	}
	detail := strings.Join(parts, " · ") + " · as of " + FormatLocal(at, "d MMM HH:mm")
	if !reset5h.IsZero() {
		detail += " · resets " + FormatLocal(reset5h, "HH:mm")
	}
	r := newReading(top, detail)
	r.Plan = capital(raw.CodingPlan.Tier)
	r.Reset5h = reset5h
	r.ObservedAt = at
	for _, w := range windows {
		r.Windows = append(r.Windows, Window{Label: w.label, Used: w.used})
		r.Details = append(r.Details, percentDetail(w.label, w.used, w.reset))
	}
	for _, w := range windows {
		if w.remaining != nil {
			if d, ok := creditsRemainingDetail(capital(w.label), *w.remaining); ok {
				r.Details = append(r.Details, d)
			}
		}
	}
	return r, true
}
