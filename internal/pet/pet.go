// Package pet paints the agent pet: Clawd, a chunky coral pixel critter for
// Claude Code, and ChatGPT's yellow Dot mascot for Codex. The caller owns the
// clock; Phase is 0..1 and Phase 0 is always the resting pose.
package pet

import (
	"image"
	"image/color"
	"math"

	xdraw "golang.org/x/image/draw"
)

// State is what one agent is doing, from the agent's own hooks.
type State int

const (
	Working State = iota
	NeedsYou
	Blocked
	Done
	Failed
)

var stateNames = [...]string{"working", "needs-you", "blocked", "done", "failed"}

func (s State) String() string {
	if int(s) < len(stateNames) {
		return stateNames[s]
	}
	return "unknown"
}

// Pet is one agent's sprite. Shape 0 is Clawd, Claude Code's coral pixel
// critter; any other shape is ChatGPT's yellow Dot. Label is kept
// for callers that still pass a herd tag. Mark is kept for callers that pass
// an identity colour; the sprites carry their own iconic colours.
type Pet struct {
	Mark       color.RGBA
	Label      string
	Shape      int
	State      State
	Phase      float64
	Pose       *Pose
	QuotaKnown bool
	QuotaUsed  float64 // 0..100; remaining stamina arc is 100 - QuotaUsed
	QuotaStale bool    // dims arc when latest refresh failed and last-good is shown
}

// ink is an unassociated colour; alpha decides how much of it lands.
type ink struct{ r, g, b float64 }

func rgbOf(h uint32) ink {
	return ink{
		r: float64(h>>16&0xff) / 255,
		g: float64(h>>8&0xff) / 255,
		b: float64(h&0xff) / 255,
	}
}

func mixInk(a, b ink, t float64) ink {
	t = clamp01(t)
	return ink{r: a.r + (b.r-a.r)*t, g: a.g + (b.g-a.g)*t, b: a.b + (b.b-a.b)*t}
}

var (
	whiteInk  = rgbOf(0xFFFFFF)
	amberInk  = rgbOf(0xFFB340)
	shadowInk = rgbOf(0x000000)

	pipRimInk   = rgbOf(0x1A1204)
	pipGlyphInk = rgbOf(0x1C1203)
	doneRingInk = rgbOf(0x0B160E)
	greenInk    = rgbOf(0x32D74B)
	redInk      = rgbOf(0xFF453A)
	ringBackInk = rgbOf(0x0F1117)
	checkInk    = rgbOf(0xF4FFF6)
)

func quotaRingInk(used float64) ink {
	switch {
	case used >= 90:
		return redInk
	case used >= 70:
		return amberInk
	default:
		return greenInk
	}
}

type quotaBar struct {
	ok     bool
	cx, cy float64
	hw, hh float64
	rem    float64
	col    ink
	alpha  float64
}

// newQuotaBar is a slim pill under the pet's feet. A ring around the sprite
// sliced through arms, bowtie and hop apex; a baseline meter touches nothing.
func newQuotaBar(p Pet, s float64) quotaBar {
	if !p.QuotaKnown {
		return quotaBar{}
	}
	used := clampRange(p.QuotaUsed, 0, 100)
	alpha := 0.95
	if p.QuotaStale {
		alpha = 0.50
	}
	return quotaBar{
		ok:    true,
		cx:    0.50 * s,
		cy:    0.915 * s,
		hw:    0.27 * s,
		hh:    math.Max(1.5, 0.025*s),
		rem:   clamp01((100 - used) / 100),
		col:   quotaRingInk(used),
		alpha: alpha,
	}
}

func (q quotaBar) paint(out *pixel, x, y float64) {
	if !q.ok {
		return
	}
	if math.Abs(y-q.cy) > q.hh+2.2 || math.Abs(x-q.cx) > q.hw+2.2 {
		return
	}
	// Dark capsule rim keeps the meter legible on light and dark taskbars.
	if d := roundRectDistance(x, y, q.cx, q.cy, q.hw+1.0, q.hh+1.0, q.hh+1.0); d < 0.8 {
		out.over(ringBackInk, 0.84*clamp01(0.6-d))
	}
	dTrack := roundRectDistance(x, y, q.cx, q.cy, q.hw, q.hh, q.hh)
	if dTrack < 0.8 {
		out.over(whiteInk, 0.16*clamp01(0.6-dTrack))
	}
	if q.rem <= 0 || dTrack >= 0.8 {
		return
	}
	fillW := math.Max(2*q.hw*q.rem, 2*q.hh)
	fx := (q.cx - q.hw) + fillW/2
	dFill := roundRectDistance(x, y, fx, q.cy, fillW/2, q.hh, q.hh)
	if d := math.Max(dTrack, dFill); d < 0.8 {
		out.over(q.col, q.alpha*clamp01(0.6-d))
	}
}

// pixel accumulates premultiplied light. over() only accepts unassociated
// colour plus alpha, so every intermediate stays valid premultiplied.
type pixel struct{ r, g, b, a float64 }

func (p *pixel) over(c ink, a float64) {
	if a <= 0 {
		return
	}
	a = clamp01(a)
	p.r = c.r*a + p.r*(1-a)
	p.g = c.g*a + p.g*(1-a)
	p.b = c.b*a + p.b*(1-a)
	p.a = a + p.a*(1-a)
}

type badge struct {
	ok      bool
	alert   bool
	s, x, y float64
	r, ring float64
}

// newBadge clamps the pip inside the slot so no antialiased edge pixel can
// touch the layered window's border.
func newBadge(state State, s, bx, by float64) badge {
	b := badge{s: s}
	switch state {
	case NeedsYou:
		b.ok, b.alert = true, true
	case Done:
		b.ok = true
	default:
		return b
	}
	b.r = math.Max(2.0, 0.095*s)
	b.ring = math.Max(1.1, 0.018*s)
	m := b.r + b.ring + 2
	b.x = math.Min(math.Max(bx, m), s-m)
	b.y = math.Min(math.Max(by, m), s-m)
	return b
}

func (b badge) paint(out *pixel, x, y float64) {
	if !b.ok {
		return
	}
	ring, disc, glyph := pipRimInk, amberInk, pipGlyphInk
	if !b.alert {
		ring, disc, glyph = doneRingInk, greenInk, checkInk
	}
	if dd := math.Hypot(x-b.x, y-b.y) - (b.r + b.ring); dd < 0.8 {
		out.over(ring, clamp01(0.6-dd)*0.95)
	}
	if dd := math.Hypot(x-b.x, y-b.y) - b.r; dd < 0.8 {
		out.over(disc, clamp01(0.6-dd))
	}
	if b.alert {
		stem := capsule(x, y, b.x, b.y-0.055*b.s, b.x, b.y+0.008*b.s, 0.021*b.s)
		dot := math.Hypot(x-b.x, y-(b.y+0.052*b.s)) - 0.024*b.s
		if dd := math.Min(stem, dot); dd < 0.8 {
			out.over(glyph, clamp01(0.6-dd))
		}
		return
	}
	stemA := capsule(x, y, b.x-0.035*b.s, b.y+0.002*b.s, b.x-0.008*b.s, b.y+0.028*b.s, 0.016*b.s)
	stemB := capsule(x, y, b.x-0.008*b.s, b.y+0.028*b.s, b.x+0.042*b.s, b.y-0.030*b.s, 0.016*b.s)
	if dd := math.Min(stemA, stemB); dd < 0.8 {
		out.over(glyph, clamp01(0.6-dd))
	}
}

func paintShadow(out *pixel, x, y, cx, cy, rx, ry, alpha float64) {
	if rx <= 0 || ry <= 0 || alpha <= 0 {
		return
	}
	if t := math.Hypot((x-cx)/rx, (y-cy)/ry); t < 1 {
		f := 1 - t
		out.over(shadowInk, alpha*f*f)
	}
}

func paintAmberGlow(out *pixel, x, y, cx, cy, rx, ry, peak float64) {
	if peak <= 0 || rx <= 0 || ry <= 0 {
		return
	}
	if t := math.Hypot((x-cx)/rx, (y-cy)/ry); t < 1 {
		f := 1 - t
		out.over(amberInk, peak*f*f)
	}
}

func pulseOf(ph float64) float64 {
	return 0.5 - 0.5*math.Cos(ph*2*math.Pi)
}

// fitCenter keeps an ellipse fully inside the slot, so its glow fades to zero
// before it can reach a border.
func fitCenter(c, r, s float64) float64 {
	if r+1 > s/2 {
		return s / 2
	}
	return math.Min(math.Max(c, r+1), s-r-1)
}

func phaseOf(v float64) float64 {
	if math.IsNaN(v) || math.IsInf(v, 0) {
		return 0
	}
	return clamp01(v)
}

// arcWave is a single 0 -> 1 -> 0 hump over [start, end].
func arcWave(p, start, end float64) float64 {
	if p <= start || p >= end {
		return 0
	}
	return math.Sin(math.Pi * (p - start) / (end - start))
}

// hopWaves is Clawd's double hop with a squash on each landing.
func hopWaves(ph float64) (hop, land float64) {
	hop = math.Min(1, arcWave(ph, 0.05, 0.30)+arcWave(ph, 0.42, 0.67))
	land = math.Min(1, arcWave(ph, 0.30, 0.40)+arcWave(ph, 0.67, 0.77))
	return hop, land
}

// ---------------------------------------------------------------------------
// Clawd: 13 x 9 pixel-art grid, flat crown, square eyes, chunky arms, four legs.

var clawdRows = [9]string{
	"..HHHHHHHHH..",
	"..BBBBBBBBB..",
	"..BBEBBBEBB..",
	"AABBBBBBBBBAA",
	"AABBBBBBBBBAA",
	"..BBBBBBBBB..",
	"..SSSSSSSSS..",
	"..L.L...L.L..",
	"..L.L...L.L..",
}

type clawdPal struct {
	high, body, shade, leg, eye, outline ink
}

var (
	coralPal = clawdPal{
		high:    rgbOf(0xF09978),
		body:    rgbOf(0xDE7C5A),
		shade:   rgbOf(0xC46142),
		leg:     rgbOf(0xBA593B),
		eye:     rgbOf(0x161010),
		outline: rgbOf(0x1C100C),
	}
	sunlitPal = clawdPal{
		high:    amberInk,
		body:    rgbOf(0xEA8B56),
		shade:   rgbOf(0xD2764A),
		leg:     rgbOf(0xC96946),
		eye:     rgbOf(0x1A1008),
		outline: rgbOf(0x241407),
	}
	slatePal = clawdPal{
		high:    rgbOf(0x827D8B),
		body:    rgbOf(0x6E6976),
		shade:   rgbOf(0x585360),
		leg:     rgbOf(0x4C4754),
		eye:     rgbOf(0x1D1B22),
		outline: rgbOf(0x17151C),
	}
)

func clawdPalette(st State) clawdPal {
	switch st {
	case NeedsYou, Blocked:
		return sunlitPal
	case Failed:
		return slatePal
	default:
		return coralPal
	}
}

// clawdAt returns the grid cell. armMode 2 raises both arms, 1 raises the right
// arm to wave; step alternates the outer/inner front leg tip for tippy-taps.
func clawdAt(row, col int, armMode, step int) byte {
	if row < 0 || row >= len(clawdRows) || col < 0 || col >= len(clawdRows[0]) {
		return '.'
	}
	if row == 8 {
		if step < 0 && (col == 2 || col == 8) {
			return '.'
		}
		if step > 0 && (col == 4 || col == 10) {
			return '.'
		}
	}
	raiseLeft := armMode == 2 && col <= 1
	raiseRight := (armMode == 2 || armMode == 1) && col >= 11
	if (raiseLeft || raiseRight) && row >= 1 && row <= 4 {
		if row == 2 || row == 3 {
			return 'A'
		}
		return '.'
	}
	return clawdRows[row][col]
}

func clawdInkFor(ch byte, pal clawdPal) ink {
	switch ch {
	case 'H':
		return pal.high
	case 'S':
		return pal.shade
	case 'L':
		return pal.leg
	default:
		return pal.body
	}
}

func resolvePose(p Pet) Pose {
	if p.Pose != nil {
		return *p.Pose
	}
	pose := Pose{ScaleX: 1, ScaleY: 1}
	ph := phaseOf(p.Phase)
	switch p.State {
	case Working:
		// Breath is invisible at rest so an idle overlay never drifts.
		if ph > 0 {
			w := math.Sin(ph * 2 * math.Pi)
			pose.Lift = 0.004 * w
			pose.ScaleY = 1 + 0.022*w
		}
	case NeedsYou:
		hop, land := hopWaves(ph)
		pose.Hop = hop
		pose.Lift = 0.14 * hop
		pose.ScaleY = 1 + 0.08*hop - 0.10*land
		pose.ScaleX = 1 - 0.04*hop + 0.08*land
		pose.Alert = 1
		pose.ArmRaise = hop
		pose.Halo = 0.56
	case Blocked:
		pulse := pulseOf(ph)
		pose.Lift = 0.03 * pulse
		pose.ScaleY = 1 + 0.02*pulse
		pose.ScaleX = 1 - 0.012*pulse
		pose.Alert = 1
		pose.Halo = 0.10 + 0.16*pulse
	case Failed:
		pose.Lift = -0.02
	}
	return pose
}

func paintClawd(dst *image.RGBA, p Pet, s float64) {
	pal := clawdPalette(p.State)
	pose := resolvePose(p)

	cell := math.Max(1.0, s*0.052)
	cw, ch := cell*pose.ScaleX, cell*pose.ScaleY
	cx := 0.5*s + pose.ShiftX*s
	left := cx - 6.5*cw
	baseBottom, shadowA := 0.88*s, 0.34
	if p.QuotaKnown {
		baseBottom, shadowA = 0.82*s, 0.24
	}
	bottom := baseBottom - pose.Lift*s
	top := bottom - 9*ch

	armMode := 0
	if pose.ArmRaise > 0.3 {
		armMode = 2
	} else if pose.Excited > 0.45 {
		armMode = 1
	}
	step := 0
	if pose.Step < -0.35 {
		step = -1
	} else if pose.Step > 0.35 {
		step = 1
	}
	attention := p.State == NeedsYou || p.State == Blocked
	alertF := clamp01(pose.Alert)
	blinkF := clamp01(pose.Blink)

	haloA := clamp01(pose.Halo)
	haloY := fitCenter(bottom-4.5*ch, 0.36*s, s)
	qb := newQuotaBar(p, s)
	b := newBadge(p.State, s, 0.80*s, top+0.03*s)

	for py := range int(s) {
		y := float64(py) + 0.5
		for px := range int(s) {
			x := float64(px) + 0.5
			var out pixel

			paintAmberGlow(&out, x, y, cx, haloY, 0.42*s, 0.36*s, haloA)
			paintShadow(&out, x, y, cx, baseBottom+0.01*s,
				0.30*s*(1-0.25*pose.Hop), 0.042*s, shadowA*(1-0.45*pose.Hop))
			qb.paint(&out, x, y)

			gx := (x - left) / cw
			gy := (y - top) / ch
			if gx > -2 && gx < 15 && gy > -2 && gy < 11 {
				ir, ic := int(math.Floor(gy)), int(math.Floor(gx))
				inside := clawdAt(ir, ic, armMode, step) != '.'

				bestD := math.Inf(1)
				var bestCh byte
				above := false
				for r := ir - 2; r <= ir+2; r++ {
					for c := ic - 2; c <= ic+2; c++ {
						fill := clawdAt(r, c, armMode, step)
						if fill == '.' {
							continue
						}
						x0 := left + float64(c)*cw
						x1 := x0 + cw
						y0 := top + float64(r)*ch
						y1 := y0 + ch
						dx := math.Max(math.Max(x0-x, x-x1), 0)
						dy := math.Max(math.Max(y0-y, y-y1), 0)
						if d := math.Hypot(dx, dy); d < bestD {
							bestD = d
							bestCh = fill
							above = x >= x0 && x <= x1 && y < y0
						}
					}
				}

				bodyCov := 0.0
				if inside {
					bodyCov = 1
					x0 := left + float64(ic)*cw
					y0 := top + float64(ir)*ch
					edge := math.Inf(1)
					if clawdAt(ir-1, ic, armMode, step) == '.' {
						edge = math.Min(edge, y-y0)
					}
					if clawdAt(ir+1, ic, armMode, step) == '.' {
						edge = math.Min(edge, y0+ch-y)
					}
					if clawdAt(ir, ic-1, armMode, step) == '.' {
						edge = math.Min(edge, x-x0)
					}
					if clawdAt(ir, ic+1, armMode, step) == '.' {
						edge = math.Min(edge, x0+cw-x)
					}
					if !math.IsInf(edge, 1) {
						bodyCov = clamp01(0.5 + edge)
					}
					bestD = 0
					bestCh = clawdAt(ir, ic, armMode, step)
				} else {
					bodyCov = clamp01(0.5 - bestD)
				}

				if !math.IsInf(bestD, 1) {
					if oc := clamp01(0.5 - (bestD - 1.1)); oc > 0 {
						col := pal.outline
						if attention && above && !inside {
							col = mixInk(pal.outline, amberInk, 0.72)
						}
						out.over(col, oc)
					}
				}
				if bodyCov > 0 && bestCh != 0 {
					out.over(clawdInkFor(bestCh, pal), bodyCov)
				}

				eyeW := 0.66 * cw
				eyeH := (0.80 + 0.16*alertF) * ch
				if p.State == Failed {
					eyeH = 0.22 * ch
				}
				eyeH = math.Max(1.0, eyeH*(1-0.82*blinkF))
				gxOff := pose.LookX * 0.32 * cw
				gyOff := pose.LookY * 0.22 * ch
				for _, col := range [2]int{4, 8} {
					ex := left + (float64(col)+0.5)*cw + gxOff
					ey := top + 2.5*ch + gyOff
					if d := roundRectDistance(x, y, ex, ey, eyeW/2, eyeH/2, 0); d < 0.8 {
						out.over(pal.eye, clamp01(0.6-d))
					}
					if (p.State == NeedsYou || p.State == Blocked) && alertF > 0 && blinkF < 0.99 {
						gxp, gyp := ex-0.16*cw, ey-0.22*ch
						if dd := math.Hypot(x-gxp, y-gyp) - 0.10*cw; dd < 0.8 {
							out.over(amberInk, 0.8*alertF*(1-blinkF)*clamp01(0.6-dd))
						}
					}
				}
			}

			b.paint(&out, x, y)
			store(dst, px, py, &out)
		}
	}
}

// ---------------------------------------------------------------------------
// ChatGPT Dot: a plump clay-yellow mascot in tall black glasses and a bowtie.

type dotPal struct {
	high, core, low, rim, rimLine ink
}

var (
	sunshinePal = dotPal{
		high:    rgbOf(0xFFE657),
		core:    rgbOf(0xFFD426),
		low:     rgbOf(0xF0A614),
		rim:     rgbOf(0xD4880C),
		rimLine: rgbOf(0x3A2804),
	}
	sunlitDotPal = dotPal{
		high:    rgbOf(0xFFEC70),
		core:    rgbOf(0xFFD426),
		low:     rgbOf(0xF2A81A),
		rim:     rgbOf(0xFFB340),
		rimLine: rgbOf(0x4A3206),
	}
	slateDotPal = dotPal{
		high:    rgbOf(0x8D887F),
		core:    rgbOf(0x78736A),
		low:     rgbOf(0x5B5750),
		rim:     rgbOf(0x4E4A44),
		rimLine: rgbOf(0x2B2822),
	}

	glassInk     = rgbOf(0x1D1D21)
	glassHighInk = rgbOf(0x484852)
	pupilInk     = rgbOf(0x161418)
	smileInk     = rgbOf(0x18181C)
	slitInk      = rgbOf(0x222026)
	bowInk       = rgbOf(0x1A1A1E)
	bowHighInk   = rgbOf(0x3D3D45)
)

func dotPalette(st State) dotPal {
	switch st {
	case NeedsYou, Blocked:
		return sunlitDotPal
	case Failed:
		return slateDotPal
	default:
		return sunshinePal
	}
}

// triangleDistance is the signed Euclidean distance to triangle abc: negative
// inside, positive outside. The unsigned part is the nearest edge; the
// half-plane signs decide the side, so winding order does not matter.
func triangleDistance(px, py, ax, ay, bx, by, cx, cy float64) float64 {
	d := math.Min(
		capsule(px, py, ax, ay, bx, by, 0),
		math.Min(
			capsule(px, py, bx, by, cx, cy, 0),
			capsule(px, py, cx, cy, ax, ay, 0)))
	c0 := (bx-ax)*(py-ay) - (by-ay)*(px-ax)
	c1 := (cx-bx)*(py-by) - (cy-by)*(px-bx)
	c2 := (ax-cx)*(py-cy) - (ay-cy)*(px-cx)
	inside := (c0 >= 0 && c1 >= 0 && c2 >= 0) || (c0 <= 0 && c1 <= 0 && c2 <= 0)
	if inside {
		return -d
	}
	return d
}

// roundedTriangle inflates the triangle by r, so every corner is a smooth
// circular arc and the clay body has no sharp point.
func roundedTriangle(px, py, ax, ay, bx, by, cx, cy, r float64) float64 {
	return triangleDistance(px, py, ax, ay, bx, by, cx, cy) - r
}

// ovalRim is the distance to an elliptical stroke centreline; negative inside
// the rubbery rim itself, so the lens stays clear.
func ovalRim(px, py, lx, ly, rx, ry, half float64) float64 {
	t := math.Hypot((px-lx)/rx, (py-ly)/ry)
	return math.Abs(t-1)*math.Min(rx, ry) - half
}

// paintSmile draws the cozy ︶ eye: a downward bow made of three capsules so
// the arc stays round at every size.
func paintSmile(out *pixel, x, y, cx, cy, span, bow, half float64, c ink) {
	prevX, prevY := cx-span, cy
	best := math.Inf(1)
	for i := 1; i <= 3; i++ {
		t := -1 + float64(i)*2/3
		nx := cx + t*span
		ny := cy + bow*(1-t*t)
		best = math.Min(best, capsule(x, y, prevX, prevY, nx, ny, half))
		prevX, prevY = nx, ny
	}
	if best < 0.8 {
		out.over(c, clamp01(0.6-best))
	}
}

func paintDots(dst *image.RGBA, p Pet, s float64) {
	pal := dotPalette(p.State)
	pose := resolvePose(p)

	cx := 0.50*s + pose.ShiftX*s
	baseBottom, shadowA := 0.86*s, 0.34
	if p.QuotaKnown {
		baseBottom, shadowA = 0.815*s, 0.24
	}
	bottom := baseBottom - pose.Lift*s
	topY := bottom - 0.56*s*pose.ScaleY
	botY := bottom
	halfBase := 0.34 * s * pose.ScaleX
	cornerR := 0.115 * s * math.Min(pose.ScaleX, pose.ScaleY)
	midY := (topY + botY) / 2

	hasTilt := math.Abs(pose.Tilt) > 1e-4
	cosT, sinT := math.Cos(-pose.Tilt), math.Sin(-pose.Tilt)

	faceX := clampRange(pose.LookX*0.022+pose.FaceLagX, -0.030, 0.030) * s
	faceY := clampRange(pose.LookY*0.014+pose.FaceLagY, -0.022, 0.022) * s

	lensRx := 0.068 * s * pose.ScaleX
	lensRy := 0.108 * s * pose.ScaleY
	rimHalf := math.Max(1.3, 0.024*s)
	lenses := [2][2]float64{
		{cx - 0.125*s*pose.ScaleX + faceX, topY + 0.235*s*pose.ScaleY + faceY},
		{cx + 0.045*s*pose.ScaleX + faceX, topY + 0.245*s*pose.ScaleY + faceY},
	}
	templeLen := math.Max(0.036, 0.062-pose.LookX*0.012) * s * pose.ScaleX

	bx := cx - 0.015*s*pose.ScaleX + faceX*0.35
	by := botY - 0.015*s*pose.ScaleY
	bowCorner := 0.028 * s
	bowTilt := clampRange(pose.BowLag, -1, 1) * 0.018 * s
	knotLx, knotLy := bx-0.015*s, by
	topLx, topLy := bx-0.145*s*pose.ScaleX, by-0.052*s*pose.ScaleY-bowTilt
	botLx, botLy := bx-0.140*s*pose.ScaleX, by+0.055*s*pose.ScaleY-bowTilt
	knotRx, knotRy := bx+0.015*s, by
	topRx, topRy := bx+0.145*s*pose.ScaleX, by-0.048*s*pose.ScaleY+bowTilt
	botRx, botRy := bx+0.140*s*pose.ScaleX, by+0.058*s*pose.ScaleY+bowTilt

	haloA := clamp01(pose.Halo)
	haloY := fitCenter(midY, 0.36*s, s)
	qb := newQuotaBar(p, s)
	badgeY := topY + 0.06*s
	if p.State == Done {
		badgeY = topY + 0.08*s
	}
	b := newBadge(p.State, s, 0.82*s, badgeY)

	pupilOffX := pose.LookX * 0.020 * s
	pupilOffY := pose.LookY * 0.022 * s
	blinkF := clamp01(pose.Blink)

	for py := range int(s) {
		y := float64(py) + 0.5
		for px := range int(s) {
			x := float64(px) + 0.5
			var out pixel

			paintAmberGlow(&out, x, y, cx, haloY, 0.42*s, 0.36*s, haloA)
			paintShadow(&out, x, y, cx, baseBottom+0.03*s,
				0.31*s*(1-0.25*pose.Hop), 0.042*s, shadowA*(1-0.45*pose.Hop))
			qb.paint(&out, x, y)

			lxCoord, lyCoord := x, y
			if hasTilt {
				dx, dy := x-cx, y-botY
				lxCoord = cx + dx*cosT - dy*sinT
				lyCoord = botY + dx*sinT + dy*cosT
			}

			body := roundedTriangle(lxCoord, lyCoord,
				cx, topY+cornerR,
				cx-halfBase+cornerR, botY-cornerR,
				cx+halfBase-cornerR, botY-cornerR, cornerR)
			if body < 0.9 {
				cov := clamp01(0.5 - body)
				if cov > 0 {
					u := (lxCoord - cx) / halfBase
					v := (lyCoord - midY) / (0.28 * s)
					depth := clamp01(-body / (0.18 * s))
					light := clamp01(0.34 - 0.34*u - 0.40*v + 0.20*depth)
					col := mixInk(pal.core, pal.high, light)
					low := clamp01(0.30*u + 0.55*v + 0.20)
					col = mixInk(col, pal.low, low*0.72)
					edge := 1 - clamp01(-body/(0.06*s))
					col = mixInk(col, pal.rim, edge*0.55)
					out.over(col, cov)
				}
				if dd := math.Abs(body); dd < 0.9 {
					out.over(pal.rimLine, 0.38*(1-dd/0.9))
				}
			}

			if body < 0 {
				for _, g := range lenses {
					lx, ly := g[0], g[1]
					if d := ovalRim(lxCoord-0.012*s, lyCoord-0.018*s, lx, ly, lensRx, lensRy, rimHalf*1.2); d < 0.8 {
						out.over(shadowInk, 0.20*clamp01(0.6-d))
					}
				}
			}

			for _, g := range lenses {
				lx, ly := g[0], g[1]
				if d := ovalRim(lxCoord, lyCoord, lx, ly, lensRx, lensRy, rimHalf); d < 0.8 {
					gu := (lxCoord - lx) / lensRx
					gv := (lyCoord - ly) / lensRy
					col := mixInk(glassInk, glassHighInk, clamp01((-gu-gv)/2.2))
					out.over(col, clamp01(0.6-d))
				}
			}
			if d := capsule(lxCoord, lyCoord,
				lenses[1][0]+lensRx, lenses[1][1]-0.01*s,
				lenses[1][0]+lensRx+templeLen, lenses[1][1]+0.005*s*pose.ScaleY,
				rimHalf*0.92); d < 0.8 {
				out.over(glassInk, clamp01(0.6-d))
			}

			for _, g := range lenses {
				lx, ly := g[0], g[1]
				switch {
				case p.State == Failed:
					if d := capsule(lxCoord, lyCoord,
						lx-0.034*s*pose.ScaleX, ly+0.004*s,
						lx+0.034*s*pose.ScaleX, ly+0.004*s,
						0.014*s); d < 0.8 {
						out.over(slitInk, clamp01(0.6-d))
					}
				case pose.Alert > 0.35:
					openF := clamp01((pose.Alert-0.35)/0.65) * (1 - 0.86*blinkF)
					prx := 0.028 * s * pose.ScaleX
					pry := math.Max(0.008*s, 0.040*s*pose.ScaleY*openF)
					pxCenter, pyCenter := lx+pupilOffX, ly+pupilOffY
					if d := (math.Hypot((lxCoord-pxCenter)/prx, (lyCoord-pyCenter)/pry) - 1) * math.Min(prx, pry); d < 0.7 {
						out.over(pupilInk, clamp01(0.5-d))
					}
					if openF > 0.45 {
						hx, hy := pxCenter-0.011*s*pose.ScaleX, pyCenter-0.014*s*pose.ScaleY
						if d := math.Hypot(lxCoord-hx, lyCoord-hy) - math.Max(0.8, 0.012*s); d < 0.7 {
							out.over(whiteInk, 0.95*clamp01((openF-0.45)/0.55)*clamp01(0.5-d))
						}
					}
				default:
					paintSmile(&out, lxCoord, lyCoord, lx+pupilOffX*0.45, ly+(0.012+0.006*blinkF)*s*pose.ScaleY,
						0.036*s*pose.ScaleX, (0.018+0.008*blinkF+0.004*pose.Excited)*s*pose.ScaleY,
						math.Max(1.0, 0.018*s), smileInk)
				}
			}

			wingL := roundedTriangle(lxCoord, lyCoord, knotLx, knotLy, topLx, topLy, botLx, botLy, bowCorner)
			wingR := roundedTriangle(lxCoord, lyCoord, knotRx, knotRy, topRx, topRy, botRx, botRy, bowCorner)
			if body < 0 {
				if d := math.Min(
					roundedTriangle(lxCoord-0.012*s, lyCoord-0.018*s, knotLx, knotLy, topLx, topLy, botLx, botLy, bowCorner),
					roundedTriangle(lxCoord-0.012*s, lyCoord-0.018*s, knotRx, knotRy, topRx, topRy, botRx, botRy, bowCorner)); d < 0.8 {
					out.over(shadowInk, 0.22*clamp01(0.6-d))
				}
			}
			if d := math.Min(wingL, wingR); d < 0.9 {
				cov := clamp01(0.5 - d)
				if cov > 0 {
					topness := clamp01((by + 0.03*s - lyCoord) / (0.10 * s))
					col := mixInk(bowInk, bowHighInk, topness*0.45)
					out.over(col, cov)
					if dd := math.Abs(d); dd < 0.55 && lyCoord < by {
						out.over(whiteInk, 0.118*cov*(1-dd/0.55))
					}
				}
			}
			if d := math.Hypot(lxCoord-bx, lyCoord-by) - 0.026*s; d < 0.8 {
				col := mixInk(bowInk, bowHighInk, clamp01((by-lyCoord)/(0.05*s))*0.5)
				out.over(col, clamp01(0.5-d))
			}

			b.paint(&out, x, y)
			store(dst, px, py, &out)
		}
	}
}

func store(dst *image.RGBA, px, py int, out *pixel) {
	i := py*dst.Stride + px*4
	a := clamp01(out.a)
	dst.Pix[i] = channel(out.r, a)
	dst.Pix[i+1] = channel(out.g, a)
	dst.Pix[i+2] = channel(out.b, a)
	dst.Pix[i+3] = uint8(math.Round(a * 255))
}

// Render paints one frame. Output is premultiplied BGRA-ready RGBA, the same
// form widget.Render returns for the layered window.
func Render(p Pet, size int) *image.RGBA {
	if size < 16 {
		size = 16
	}
	s := float64(size)
	img := image.NewRGBA(image.Rect(0, 0, size, size))
	if p.Shape == 0 {
		paintClawd(img, p, s)
	} else {
		paintDots(img, p, s)
	}
	if p.Pose != nil {
		sc := p.Pose.Scale
		if sc <= 0 {
			sc = 1
		}
		op := p.Pose.Opacity
		if op <= 0 {
			op = 1
		}
		if sc < 0.995 {
			side := max(4, int(math.Round(s*clampRange(sc, 0.2, 1.0))))
			off := (size - side) / 2
			scaled := image.NewRGBA(image.Rect(0, 0, size, size))
			xdraw.CatmullRom.Scale(scaled, image.Rect(off, off, off+side, off+side), img, img.Bounds(), xdraw.Over, nil)
			img = scaled
		}
		if op < 0.995 {
			f := clamp01(op)
			for i := 0; i < len(img.Pix); i++ {
				img.Pix[i] = uint8(math.Round(float64(img.Pix[i]) * f))
			}
		}
	}
	normalizePremultiplied(img)
	return img
}

func normalizePremultiplied(img *image.RGBA) {
	for i := 0; i < len(img.Pix); i += 4 {
		a := img.Pix[i+3]
		if img.Pix[i] > a {
			img.Pix[i] = a
		}
		if img.Pix[i+1] > a {
			img.Pix[i+1] = a
		}
		if img.Pix[i+2] > a {
			img.Pix[i+2] = a
		}
	}
}

func channel(v, a float64) uint8 {
	if v <= 0 {
		return 0
	}
	if v > a {
		v = a
	}
	return uint8(math.Round(v * 255))
}

func capsule(px, py, ax, ay, bx, by, r float64) float64 {
	dx, dy := bx-ax, by-ay
	ll := dx*dx + dy*dy
	t := 0.0
	if ll > 0 {
		t = clamp01(((px-ax)*dx + (py-ay)*dy) / ll)
	}
	return math.Hypot(px-(ax+t*dx), py-(ay+t*dy)) - r
}

func roundRectDistance(px, py, cx, cy, hw, hh, r float64) float64 {
	r = math.Min(r, math.Min(hw, hh))
	qx := math.Abs(px-cx) - (hw - r)
	qy := math.Abs(py-cy) - (hh - r)
	ox, oy := math.Max(qx, 0), math.Max(qy, 0)
	return math.Hypot(ox, oy) + math.Min(math.Max(qx, qy), 0) - r
}

func clamp01(v float64) float64 { return math.Min(1, math.Max(0, v)) }

// HitTest reports whether p is inside the resting body envelope of either
// sprite, for click-to-open.
func HitTest(size int, p image.Point) bool {
	if size < 16 {
		size = 16
	}
	s := float64(size)
	x, y := float64(p.X)+0.5, float64(p.Y)+0.5
	if x < 0 || y < 0 || x >= s || y >= s {
		return false
	}
	return x >= 0.12*s && x <= 0.88*s && y >= 0.42*s && y <= 0.90*s
}
