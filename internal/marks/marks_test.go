package marks

import (
	"crypto/sha256"
	"testing"

	"agent-quota/internal/raster"
)

func TestDrawProvidesDistinctAgentMarksAtPillSize(t *testing.T) {
	ids := []string{"claude", "kiro", "codex", "opendesign", "copilot", "devin", "antigravity", "grokbot", "commandcode", "qoder", "opencode"}
	seen := map[[32]byte]string{}
	for _, id := range ids {
		c := raster.New(24, 24)
		Draw(c, id, 5, 5, 14)
		ink, antialiased := 0, false
		for i := 3; i < len(c.Img.Pix); i += 4 {
			a := c.Img.Pix[i]
			if a != 0 {
				ink++
				antialiased = antialiased || a < 255
			}
		}
		// Marks are bare glyphs now, not filled tiles: the threshold only has to
		// catch a blank or unreadable mark at 14 px, not measure tile coverage.
		if ink < 20 {
			t.Errorf("%s rendered only %d nontransparent pixels", id, ink)
		}
		if !antialiased {
			t.Errorf("%s has no antialiased glyph edge", id)
		}
		digest := sha256.Sum256(c.Img.Pix)
		if other, ok := seen[digest]; ok {
			t.Errorf("%s rendered the same pixels as %s", id, other)
		}
		seen[digest] = id
	}
}

// The quota readers still report "codex" for OpenAI's agent, so the old ID must
// render the ChatGPT mark rather than falling back to a placeholder.
func TestCodexRendersTheChatGPTMark(t *testing.T) {
	render := func(id string) [32]byte {
		c := raster.New(32, 32)
		Draw(c, id, 0, 0, 32)
		return sha256.Sum256(c.Img.Pix)
	}
	if render("codex") != render("chatgpt") {
		t.Error("codex and chatgpt must render the same mark")
	}
}
