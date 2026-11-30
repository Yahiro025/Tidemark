package quota

import (
	"bytes"
	"encoding/json"
	"io"
	"math"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"

	"agent-quota/internal/core"
)

const (
	claudeResetHistoryVersion   = 1
	claudeResetHistoryMaxBytes  = 16 << 10
	claudeResetHistoryMaxGrants = 256
)

var claudeResetHistoryMu sync.Mutex

type claudeResetHistoryWindow struct {
	Label   string  `json:"label"`
	Used    float64 `json:"used"`
	ResetAt int64   `json:"reset_at,omitempty"`
}

type claudeResetHistoryGrant struct {
	Kind      ResetCreditKind `json:"kind"`
	Count     int             `json:"count"`
	ExpiresAt int64           `json:"expires_at,omitempty"`
}

type claudeResetHistoryFile struct {
	Version    int                        `json:"version"`
	Scope      string                     `json:"scope"`
	Identity   string                     `json:"identity"`
	ObservedAt int64                      `json:"observed_at"`
	Windows    []claudeResetHistoryWindow `json:"windows"`
	Status     ResetCreditStatus          `json:"status"`
	Grants     []claudeResetHistoryGrant  `json:"grants"`
}

func recordClaudeResetHistory(identity string, r Reading, now time.Time) bool {
	scope := claudeScope()
	if !strictClaudeResetHash(identity) || scope == "" || now.IsZero() || r.ResetCredits == nil {
		return false
	}
	if (!r.ObservedAt.IsZero() && !r.ObservedAt.Equal(now)) ||
		(!r.ResetCredits.ObservedAt.IsZero() && !r.ResetCredits.ObservedAt.Equal(now)) {
		return false
	}
	if r.ResetCredits.Status != ResetCreditsAvailable && r.ResetCredits.Status != ResetCreditsUnsupported {
		return false
	}
	observedAt, ok := claudeResetHistoryUnixNano(now)
	if !ok {
		return false
	}
	scopeHash := claudeHash(scope)
	record := claudeResetHistoryFile{
		Version:    claudeResetHistoryVersion,
		Scope:      scopeHash,
		Identity:   identity,
		ObservedAt: observedAt,
		Windows:    make([]claudeResetHistoryWindow, 0, 3),
		Status:     r.ResetCredits.Status,
		Grants:     make([]claudeResetHistoryGrant, 0, len(r.ResetCredits.Grants)),
	}
	if len(r.Windows) > 2 || len(r.ResetCredits.Grants) > claudeResetHistoryMaxGrants {
		return false
	}
	for _, window := range r.Windows {
		label := strings.ToLower(strings.TrimSpace(window.Label))
		if label != "5h" && label != "week" {
			return false
		}
		if !validClaudeResetHistoryPercent(window.Used) {
			return false
		}
		resetAt, ok := claudeResetHistoryWindowReset(r.Details, label, now)
		if !ok {
			return false
		}
		if label == "5h" && !r.Reset5h.IsZero() {
			reset, valid := claudeResetHistoryUnixNano(r.Reset5h)
			if !valid || !r.Reset5h.After(now) || r.Reset5h.After(now.Add(30*24*time.Hour)) ||
				(resetAt != 0 && resetAt != reset) {
				return false
			}
			resetAt = reset
		}
		record.Windows = append(record.Windows, claudeResetHistoryWindow{Label: label, Used: window.Used, ResetAt: resetAt})
	}
	if len(r.Windows) > 0 {
		if fable, ok := claudeResetHistoryFable(r.Details, now); ok {
			record.Windows = append(record.Windows, fable)
		}
	}
	if !claudeResetHistoryWindowsValid(record.Windows, now) {
		return false
	}
	if record.Status == ResetCreditsUnsupported && len(r.ResetCredits.Grants) != 0 {
		return false
	}
	maxInt := int(^uint(0) >> 1)
	total := 0
	for _, grant := range r.ResetCredits.Grants {
		if !validClaudeResetHistoryKind(grant.Kind) || grant.Count <= 0 || grant.Count > maxInt-total {
			return false
		}
		total += grant.Count
		var expiresAt int64
		if !grant.ExpiresAt.IsZero() {
			expiresAt, ok = claudeResetHistoryUnixNano(grant.ExpiresAt)
			if !ok || expiresAt <= observedAt {
				return false
			}
		}
		record.Grants = append(record.Grants, claudeResetHistoryGrant{Kind: grant.Kind, Count: grant.Count, ExpiresAt: expiresAt})
	}

	data, err := json.Marshal(record)
	if err != nil || len(data) > claudeResetHistoryMaxBytes {
		return false
	}

	claudeResetHistoryMu.Lock()
	defer claudeResetHistoryMu.Unlock()
	path := claudeResetHistoryPath(scopeHash, identity)
	dir := filepath.Dir(path)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return false
	}
	tmp, err := os.CreateTemp(dir, ".reset-*.tmp")
	if err != nil {
		return false
	}
	tmpName := tmp.Name()
	defer os.Remove(tmpName)
	if err = tmp.Chmod(0o600); err == nil {
		_, err = tmp.Write(data)
	}
	if err == nil {
		err = tmp.Sync()
	}
	if closeErr := tmp.Close(); err == nil {
		err = closeErr
	}
	if err != nil || os.Rename(tmpName, path) != nil {
		return false
	}
	return true
}

func claudeResetHistory(identity string, now time.Time) (Reading, bool) {
	scope := claudeScope()
	if !strictClaudeResetHash(identity) || scope == "" || now.IsZero() {
		return Reading{}, false
	}
	scopeHash := claudeHash(scope)

	claudeResetHistoryMu.Lock()
	defer claudeResetHistoryMu.Unlock()
	path := claudeResetHistoryPath(scopeHash, identity)
	info, err := os.Lstat(path)
	if err != nil || !info.Mode().IsRegular() || info.Mode()&os.ModeSymlink != 0 || info.Size() > claudeResetHistoryMaxBytes {
		return Reading{}, false
	}
	file, err := os.Open(path)
	if err != nil {
		return Reading{}, false
	}
	defer file.Close()
	openedInfo, err := file.Stat()
	if err != nil || !openedInfo.Mode().IsRegular() || !os.SameFile(info, openedInfo) {
		return Reading{}, false
	}
	data, err := io.ReadAll(io.LimitReader(file, claudeResetHistoryMaxBytes+1))
	if err != nil || len(data) > claudeResetHistoryMaxBytes {
		return Reading{}, false
	}
	var record claudeResetHistoryFile
	dec := json.NewDecoder(bytes.NewReader(data))
	dec.DisallowUnknownFields()
	if dec.Decode(&record) != nil || dec.Decode(new(any)) != io.EOF {
		return Reading{}, false
	}
	observedAt, ok := claudeResetHistoryReadTime(record.ObservedAt)
	if !ok || observedAt.After(now.Add(30*time.Second)) ||
		record.Version != claudeResetHistoryVersion || record.Scope != scopeHash || record.Identity != identity ||
		record.Windows == nil || record.Grants == nil ||
		!claudeResetHistoryWindowsValid(record.Windows, observedAt) ||
		(record.Status != ResetCreditsAvailable && record.Status != ResetCreditsUnsupported) ||
		(record.Status == ResetCreditsUnsupported && len(record.Grants) != 0) ||
		len(record.Grants) > claudeResetHistoryMaxGrants {
		return Reading{}, false
	}
	grants := make([]ResetCreditGrant, 0, len(record.Grants))
	maxInt := int(^uint(0) >> 1)
	total := 0
	for _, grant := range record.Grants {
		if !validClaudeResetHistoryKind(grant.Kind) || grant.Count <= 0 || grant.Count > maxInt-total {
			return Reading{}, false
		}
		total += grant.Count
		var expiresAt time.Time
		if grant.ExpiresAt != 0 {
			expiresAt, ok = claudeResetHistoryReadTime(grant.ExpiresAt)
			if !ok || !expiresAt.After(observedAt) {
				return Reading{}, false
			}
			if !expiresAt.After(now) {
				continue
			}
		}
		grants = append(grants, ResetCreditGrant{Kind: grant.Kind, Count: grant.Count, ExpiresAt: expiresAt})
	}
	return claudeResetHistoryReading(record, observedAt, grants, now), true
}

func claudeResetHistoryPath(scopeHash, identity string) string {
	return filepath.Join(core.Support(), "claude-reset-history", scopeHash, identity+".json")
}

func strictClaudeResetHash(value string) bool {
	if len(value) != 64 {
		return false
	}
	for _, c := range value {
		if (c < '0' || c > '9') && (c < 'a' || c > 'f') {
			return false
		}
	}
	return true
}

func validClaudeResetHistoryPercent(value float64) bool {
	return !math.IsNaN(value) && !math.IsInf(value, 0) && value >= 0 && value <= 100
}

func validClaudeResetHistoryKind(kind ResetCreditKind) bool {
	switch kind {
	case ResetCreditSession, ResetCreditWeekly, ResetCreditFable, ResetCreditFull, ResetCreditUnknown:
		return true
	default:
		return false
	}
}

func claudeResetHistoryUnixNano(value time.Time) (int64, bool) {
	if value.IsZero() || value.Year() < 1678 || value.Year() > 2262 {
		return 0, false
	}
	utc := value.UTC()
	nanos := utc.UnixNano()
	return nanos, time.Unix(0, nanos).UTC().Equal(utc) && nanos > 0
}

func claudeResetHistoryReadTime(nanos int64) (time.Time, bool) {
	if nanos <= 0 {
		return time.Time{}, false
	}
	value := time.Unix(0, nanos).UTC()
	return value, value.UnixNano() == nanos
}

func claudeResetHistoryWindowReset(details []Detail, label string, observedAt time.Time) (int64, bool) {
	var found time.Time
	matches := 0
	for _, detail := range details {
		if strings.ToLower(strings.TrimSpace(detail.Label)) != label {
			continue
		}
		matches++
		found = detail.ResetAt
	}
	if matches > 1 {
		return 0, false
	}
	if found.IsZero() {
		return 0, true
	}
	resetAt, ok := claudeResetHistoryUnixNano(found)
	if !ok || !found.After(observedAt) || found.After(observedAt.Add(30*24*time.Hour)) {
		return 0, false
	}
	return resetAt, true
}

func claudeResetHistoryFable(details []Detail, observedAt time.Time) (claudeResetHistoryWindow, bool) {
	var found *Detail
	for i := range details {
		if details[i].Label != "Weekly · Fable" {
			continue
		}
		if found != nil {
			return claudeResetHistoryWindow{}, false
		}
		found = &details[i]
	}
	if found == nil || !strings.HasSuffix(found.Value, "% used") {
		return claudeResetHistoryWindow{}, false
	}
	used, err := strconv.ParseFloat(strings.TrimSuffix(found.Value, "% used"), 64)
	if err != nil || !validClaudeResetHistoryPercent(used) {
		return claudeResetHistoryWindow{}, false
	}
	var resetAt int64
	if !found.ResetAt.IsZero() {
		var ok bool
		resetAt, ok = claudeResetHistoryUnixNano(found.ResetAt)
		if !ok || !found.ResetAt.After(observedAt) || found.ResetAt.After(observedAt.Add(30*24*time.Hour)) {
			return claudeResetHistoryWindow{}, false
		}
	}
	return claudeResetHistoryWindow{Label: "fable", Used: used, ResetAt: resetAt}, true
}

func claudeResetHistoryWindowsValid(windows []claudeResetHistoryWindow, observedAt time.Time) bool {
	if len(windows) > 3 || (len(windows) == 1 && windows[0].Label == "fable") {
		return false
	}
	lastOrder := -1
	for _, window := range windows {
		order := -1
		switch window.Label {
		case "5h":
			order = 0
		case "week":
			order = 1
		case "fable":
			order = 2
		}
		if order <= lastOrder || !validClaudeResetHistoryPercent(window.Used) {
			return false
		}
		lastOrder = order
		if window.ResetAt == 0 {
			continue
		}
		resetAt, ok := claudeResetHistoryReadTime(window.ResetAt)
		if !ok || !resetAt.After(observedAt) || resetAt.After(observedAt.Add(30*24*time.Hour)) {
			return false
		}
	}
	return true
}

func claudeResetHistoryReading(record claudeResetHistoryFile, observedAt time.Time, grants []ResetCreditGrant, now time.Time) Reading {
	credits := &ResetCredits{Status: ResetCreditsStale, ObservedAt: observedAt, Grants: grants}
	r := Reading{ObservedAt: observedAt, ResetCredits: credits}
	var top *claudeResetHistoryWindow
	parts := make([]string, 0, len(record.Windows))
	for i := range record.Windows {
		window := &record.Windows[i]
		if window.Label == "fable" {
			var reset time.Time
			if window.ResetAt != 0 {
				reset, _ = claudeResetHistoryReadTime(window.ResetAt)
			}
			r.Details = append(r.Details, percentDetail("Weekly · Fable", window.Used, timePointer(reset)))
			continue
		}
		r.Windows = append(r.Windows, Window{Label: window.Label, Used: window.Used})
		var reset time.Time
		if window.ResetAt != 0 {
			reset, _ = claudeResetHistoryReadTime(window.ResetAt)
		}
		r.Details = append(r.Details, percentDetail(window.Label, window.Used, timePointer(reset)))
		parts = append(parts, window.Label+" "+Custom(window.Used, 0)+"%")
		if top == nil || window.Used > top.Used || (window.Used == top.Used && top.ResetAt == 0 && window.ResetAt != 0) {
			top = window
		}
		if window.Label == "5h" && !reset.IsZero() && reset.After(now) {
			r.Reset5h = reset
		}
	}
	if top == nil {
		return r
	}
	used := top.Used
	r.Used = &used
	if top.ResetAt != 0 {
		reset, _ := claudeResetHistoryReadTime(top.ResetAt)
		shown := FormatLocal(reset, "d MMM HH:mm")
		if sameLocalDay(reset, now) {
			shown = FormatLocal(reset, "HH:mm")
		}
		parts = append(parts, "resets "+shown)
	}
	parts = append(parts, "as of "+FormatLocal(observedAt, "HH:mm"))
	r.Detail = strings.Join(parts, " · ")
	return r
}

func timePointer(value time.Time) *time.Time {
	if value.IsZero() {
		return nil
	}
	return &value
}
