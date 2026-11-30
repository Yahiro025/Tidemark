package quota

// The quota roster crosses the Go/Rust boundary once: quota.ItemAll names the
// eleven agents and their order, and the native UI's QUOTA_AGENT_IDS must copy
// that exactly. testdata/roster.json is the shared fixture, the Rust
// `roster_matches_go` test reads it with include_str!, and this test keeps it
// honest. Run with UPDATE_ROSTER=1 to regenerate after a roster change; a
// stale file otherwise fails CI, which replaces the old Bun
// rosterParity.test.ts gate.

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"testing"
)

// rosterFixture is the whole fixture: one ordered array, nothing else, so the
// file has no formatting freedom to drift.
type rosterFixture struct {
	Agents []string `json:"agents"`
}

func rosterFixturePath() string {
	return filepath.Join("testdata", "roster.json")
}

func TestRosterFixtureMatchesItemAll(t *testing.T) {
	path := rosterFixturePath()

	if os.Getenv("UPDATE_ROSTER") == "1" {
		raw, err := json.Marshal(rosterFixture{Agents: ItemAll[:]})
		if err != nil {
			t.Fatalf("marshal roster: %v", err)
		}
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatalf("create testdata: %v", err)
		}
		if err := os.WriteFile(path, append(raw, '\n'), 0o644); err != nil {
			t.Fatalf("write %s: %v", path, err)
		}
	}

	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read %s (run with UPDATE_ROSTER=1 to create it): %v", path, err)
	}
	var got rosterFixture
	if err := json.Unmarshal(raw, &got); err != nil {
		t.Fatalf("decode %s: %v", path, err)
	}
	want := ItemAll[:]
	if !slices.Equal(got.Agents, want) {
		t.Fatalf("roster fixture drifted from quota.ItemAll:\n got: %v\nwant: %v\nregenerate with UPDATE_ROSTER=1 go test ./quota -run TestRoster", got.Agents, want)
	}
	if len(got.Agents) != len(want) {
		t.Fatalf("roster fixture has %d agents, want %d", len(got.Agents), len(want))
	}
}
