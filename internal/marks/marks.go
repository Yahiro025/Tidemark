package marks

import (
	"bytes"
	"embed"
	"image"
	"image/color"
	"image/png"
	"math"
	"sync"

	"agent-quota/internal/raster"
	xdraw "golang.org/x/image/draw"
)

// Logo assets are kept beside this package so screenshots and the widget use the same
// source artwork at every raster scale.
//
//go:embed assets/*.png
var logoFiles embed.FS

// mark is one bare brand glyph: no tile, no plate. `art` is the embedded raster for
// marks whose official artwork is not a single path, `paths` the ones that are.
type mark struct {
	// pad shrinks the glyph inside its box: optical sizing, not a tile inset.
	pad float64
	// box is the art's own viewBox; glyphs are fitted into it.
	box [4]float32
	// ink tints monochrome paths. Chromatic marks draw their own colour and leave it zero.
	ink color.RGBA
	// art names an embedded PNG. Set for marks whose official source is raster.
	art string
}

var marks = map[string]mark{
	// Claude's official asterisk ships in brand orange.
	"claude": {pad: .16, box: [4]float32{0, 0, 248, 248}, ink: color.RGBA{R: 0xD9, G: 0x77, B: 0x57, A: 0xFF}},
	// Kiro's ghost keeps its purple; the eyes are transparent in the asset.
	"kiro": {pad: .16, art: "kiro.png"},
	// ChatGPT's blossom is monochrome by design.
	"chatgpt": {pad: .13, box: [4]float32{0, 0, 180, 180}, ink: color.RGBA{R: 0xF2, G: 0xF4, B: 0xF7, A: 0xFF}},
	// Open Design's compass needle is white on any surface.
	"opendesign": {pad: .13, art: "opendesign.png"},
	// Copilot's Octicon is the mark; GitHub publishes it for light and dark alike.
	"copilot": {pad: .14, box: [4]float32{0, 0, 24, 24}, ink: color.RGBA{R: 0xF2, G: 0xF4, B: 0xF7, A: 0xFF}},
	// Devin is a secondary mark, so it sits one step below white.
	"devin": {pad: .14, box: [4]float32{70, 50.12, 286.54, 326.04}, ink: color.RGBA{R: 0xA8, G: 0xA3, B: 0xAE, A: 0xFF}},
	// Antigravity's official favicon is its own gradient, so it keeps full colour.
	"antigravity": {pad: .12, art: "antigravity.png"},
	// Grok's slash is white.
	"grokbot": {pad: .15, box: [4]float32{56, 56, 400, 400}, ink: color.RGBA{R: 0xF2, G: 0xF4, B: 0xF7, A: 0xFF}},
	// Command Code's knot is white.
	"commandcode": {pad: .11, art: "commandcode.png"},
	// Qoder's lens is an outline, so it needs a step of contrast to stay legible.
	"qoder": {pad: .13, art: "qoder.png"},
	// OpenCode's frame is white with a lighter lower inset.
	"opencode": {pad: .14, box: [4]float32{128, 96, 256, 320}, ink: color.RGBA{R: 0xF2, G: 0xF4, B: 0xF7, A: 0xFF}},
}

// OpenAI's ChatGPT mark replaced Codex's: the quota readers still report the
// "codex" ID, so both IDs resolve to the same blossom.
func init() {
	marks["codex"] = marks["chatgpt"]
}

var (
	Green = color.RGBA{0x32, 0xD7, 0x4B, 0xFF}
	Amber = color.RGBA{0xFF, 0xB3, 0x40, 0xFF}
	Red   = color.RGBA{0xFF, 0x45, 0x3A, 0xFF}
	Grey  = color.RGBA{0x6B, 0x72, 0x80, 0xFF}
	Track = color.RGBA{0xFF, 0xFF, 0xFF, 0x33}
	Panel = color.RGBA{0x18, 0x1B, 0x20, 0xF2}
	Pill  = color.RGBA{0x18, 0x1B, 0x20, 0xE6}
	White = color.RGBA{0xF2, 0xF4, 0xF7, 0xFF}
	Dim   = color.RGBA{0x9A, 0xA0, 0xB2, 0xFF}
)

// ForUsed picks the quota ring colour using the original Hover palette.
func ForUsed(used float64) color.RGBA {
	switch {
	case used >= 90:
		return Red
	case used >= 70:
		return Amber
	default:
		return Green
	}
}

// Draw paints the agent's bare mark into the box. Marks carry no tile: the glyph is
// the whole control, which is what keeps the rail quiet at 18 px.
func Draw(c *raster.Canvas, id string, x, y, size int) {
	if c == nil || size <= 0 {
		return
	}
	m, ok := marks[id]
	if !ok {
		m = mark{pad: .10, box: [4]float32{0, 0, 24, 24}, ink: color.RGBA{R: 0xD4, G: 0xD8, B: 0xE0, A: 0xFF}}
	}
	box := float64(size) * (1 - 2*m.pad)
	glyphX := x + int(math.Round(float64(size)*m.pad))
	glyphY := y + int(math.Round(float64(size)*m.pad))

	if m.art != "" {
		target := image.Rect(glyphX, glyphY, glyphX+int(math.Round(box)), glyphY+int(math.Round(box)))
		art := logo(m.art)
		xdraw.CatmullRom.Scale(c.Img, target, art, art.Bounds(), xdraw.Over, nil)
		return
	}

	k := box / float64(m.box[2])
	if m.box[3] > m.box[2] {
		k = box / float64(m.box[3])
	}
	w := max(1, int(math.Ceil(float64(m.box[2])*k)))
	h := max(1, int(math.Ceil(float64(m.box[3])*k)))
	gx := glyphX + int(math.Round((box-float64(m.box[2])*k)/2))
	gy := glyphY + int(math.Round((box-float64(m.box[3])*k)/2))

	switch id {
	case "claude":
		c.FillPathRect(markClaude, m.box, gx, gy, w, h, m.ink, false)
	case "codex", "chatgpt":
		c.FillPathRect(markChatGPT, m.box, gx, gy, w, h, m.ink, false)
	case "copilot":
		c.FillPathRect(markCopilot, m.box, gx, gy, w, h, m.ink, false)
	case "devin":
		c.FillPathRect(markDevin, m.box, gx, gy, w, h, m.ink, false)
	case "grokbot":
		c.FillPathRect(markGrok, m.box, gx, gy, w, h, m.ink, false)
	case "opencode":
		c.FillPathRect(markOpenCodeInner, m.box, gx, gy, w, h, color.RGBA{R: 0x5A, G: 0x58, B: 0x58, A: 0xFF}, false)
		c.FillPathRect(markOpenCodeOuter, m.box, gx, gy, w, h, m.ink, true)
	default:
		// Keep unknown IDs legible without adding text dependencies to the painter.
		c.FillPath("M 5 4 L 19 4 L 19 20 L 5 20 Z", [4]float32{0, 0, 24, 24}, gx, gy, max(w, h), m.ink, false)
	}
}

var artCache sync.Map // name -> image.Image

func logo(name string) image.Image {
	if v, ok := artCache.Load(name); ok {
		return v.(image.Image)
	}
	b, err := logoFiles.ReadFile("assets/" + name)
	if err != nil {
		panic(err)
	}
	img, err := png.Decode(bytes.NewReader(b))
	if err != nil {
		panic(err)
	}
	artCache.Store(name, img)
	return img
}

// Accent is the signature colour used when an agent has no usage percentage.
func Accent(id string) color.RGBA {
	switch id {
	case "claude":
		return color.RGBA{0xD9, 0x77, 0x57, 0xFF}
	case "kiro":
		return color.RGBA{0x90, 0x46, 0xFF, 0xFF}
	case "codex", "chatgpt":
		return color.RGBA{0xF2, 0xF4, 0xF7, 0xFF}
	case "opendesign":
		return color.RGBA{0xF2, 0xF4, 0xF7, 0xFF}
	case "copilot":
		return color.RGBA{0xF2, 0xF4, 0xF7, 0xFF}
	case "devin":
		return color.RGBA{0xA8, 0xA3, 0xAE, 0xFF}
	case "antigravity":
		return color.RGBA{0x31, 0x86, 0xFF, 0xFF}
	case "grokbot":
		return color.RGBA{0xF2, 0xF4, 0xF7, 0xFF}
	case "commandcode":
		return color.RGBA{0xF2, 0xF4, 0xF7, 0xFF}
	case "qoder":
		return color.RGBA{0xA8, 0xA3, 0xAE, 0xFF}
	case "opencode":
		return color.RGBA{0xF2, 0xF4, 0xF7, 0xFF}
	default:
		return Grey
	}
}
