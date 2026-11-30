package pet

import (
	"crypto/sha256"
	"image"
	"image/color"
	"math"
	"testing"
	"time"
)

var testMark = color.RGBA{0x6C, 0x8C, 0xFF, 0xFF}

func frameHash(p Pet, size int) [32]byte {
	img := Render(p, size)
	return sha256.Sum256(img.Pix)
}

func TestStatesPaintDistinctFrames(t *testing.T) {
	states := []State{Working, NeedsYou, Blocked, Done, Failed}
	for _, shape := range []int{0, 1} {
		seen := map[[32]byte]State{}
		for _, s := range states {
			h := frameHash(Pet{Mark: testMark, Shape: shape, State: s, Phase: 0.25}, 40)
			if prev, dup := seen[h]; dup {
				t.Fatalf("shape %d: %s and %s paint the same frame", shape, prev, s)
			}
			seen[h] = s
		}
	}
}

func TestFrameIsPremultiplied(t *testing.T) {
	// The layered window reads the pixels as premultiplied BGRA. Any channel
	// above alpha would brighten the taskbar underneath.
	for _, shape := range []int{0, 1} {
		for _, state := range []State{Working, NeedsYou, Blocked, Done, Failed} {
			for _, phase := range []float64{0, 0.17, 0.35, 0.5} {
				for _, size := range []int{48, 70} {
					img := Render(Pet{Mark: testMark, Label: "X", Shape: shape, State: state, Phase: phase}, size)
					for i := 0; i < len(img.Pix); i += 4 {
						a := img.Pix[i+3]
						for c := range 3 {
							if img.Pix[i+c] > a {
								t.Fatalf("shape %d %s phase %.3f size %d pixel %d channel %d = %d exceeds alpha %d",
									shape, state, phase, size, i/4, c, img.Pix[i+c], a)
							}
						}
					}
				}
			}
		}
	}
}

func TestClockAnimatesTheLiveStates(t *testing.T) {
	for _, shape := range []int{0, 1} {
		for _, s := range []State{Working, NeedsYou, Blocked} {
			if frameHash(Pet{Mark: testMark, Shape: shape, State: s, Phase: 0}, 40) ==
				frameHash(Pet{Mark: testMark, Shape: shape, State: s, Phase: 0.25}, 40) {
				t.Fatalf("shape %d: %s ignores Phase, so it would sit still", shape, s)
			}
		}
	}
}

func TestHerdIdentityDistinct(t *testing.T) {
	c := Render(Pet{Label: "C", Shape: 0, State: Working}, 56)
	x := Render(Pet{Label: "X", Shape: 1, State: Working}, 56)
	if sha256.Sum256(c.Pix) == sha256.Sum256(x.Pix) {
		t.Fatal("Clawd and the ChatGPT dots paint the same frame")
	}

	warm, yellow, dark := false, false, false
	for i := 0; i < len(c.Pix); i += 4 {
		if c.Pix[i+3] == 0 {
			continue
		}
		r, g, b := c.Pix[i], c.Pix[i+1], c.Pix[i+2]
		if r > g && g > b && r > 150 {
			warm = true
			break
		}
	}
	for i := 0; i < len(x.Pix); i += 4 {
		r, g, b, a := x.Pix[i], x.Pix[i+1], x.Pix[i+2], x.Pix[i+3]
		if r > 210 && g > 170 && b < 100 {
			yellow = true
		}
		if r < 60 && g < 60 && b < 60 && a > 200 {
			dark = true
		}
	}
	if !warm {
		t.Fatal("Clawd has no warm coral pixel")
	}
	if !yellow {
		t.Fatal("ChatGPT Dot has no sunshine-yellow body pixel")
	}
	if !dark {
		t.Fatal("ChatGPT Dot has no matte glasses or bowtie pixel")
	}
}

func TestNeedsYouHasAmberCueAndNoEdgeClip(t *testing.T) {
	for _, shape := range []int{0, 1} {
		for _, size := range []int{56, 70} {
			img := Render(Pet{Label: "X", Shape: shape, State: NeedsYou, Phase: 0.17}, size)
			amber := 0
			for y := range size {
				for x := range size {
					i := y*img.Stride + x*4
					r, g, b, a := img.Pix[i], img.Pix[i+1], img.Pix[i+2], img.Pix[i+3]
					if r > 180 && g > 100 && r > b+80 {
						amber++
					}
					if a > 32 && (y == 0 || y == size-1 || x == 0 || x == size-1) {
						t.Fatalf("shape %d size %d: opaque pixel clipped at (%d,%d) alpha %d", shape, size, x, y, a)
					}
				}
			}
			if amber < 8 {
				t.Fatalf("shape %d size %d: needs-you frame has only %d strong amber pixels", shape, size, amber)
			}
		}
	}
}

func TestRestingPoseIsStatic(t *testing.T) {
	for _, shape := range []int{0, 1} {
		for _, state := range []State{Working, NeedsYou, Blocked, Done, Failed} {
			p := Pet{Mark: testMark, Label: "C", Shape: shape, State: state, Phase: 0}
			if frameHash(p, 48) != frameHash(p, 48) {
				t.Fatalf("shape %d %s is not deterministic at Phase 0", shape, state)
			}
		}
	}
}

func TestHitTestCoversTheBodyOnly(t *testing.T) {
	const size = 40
	for _, pt := range []image.Point{
		{size / 2, size / 2},
		{size / 2, size * 7 / 10},
		{size * 3 / 10, size * 6 / 10},
	} {
		if !HitTest(size, pt) {
			t.Fatalf("body point %v misses", pt)
		}
	}
	if HitTest(size, image.Pt(1, 1)) {
		t.Fatal("empty corner hits")
	}
	if HitTest(size, image.Pt(size/2, 1)) {
		t.Fatal("empty top edge hits")
	}
	if HitTest(size, image.Pt(size-1, size-1)) {
		t.Fatal("empty bottom corner hits")
	}
}

func TestAnimatorSpringInterruptsSmoothly(t *testing.T) {
	a := NewAnimator(1, NeedsYou)
	var prev Pose
	for range 30 {
		prev = a.Update(16 * time.Millisecond)
		if prev.Lift > 0.05 {
			break
		}
	}
	if prev.Lift <= 0.05 {
		t.Fatalf("expected mid-hop lift > 0.05, got %.4f", prev.Lift)
	}
	a.SetState(Working)
	next := a.Update(16 * time.Millisecond)
	if math.Abs(next.Lift-prev.Lift) >= 0.04 {
		t.Fatalf("lift teleported on interruption: prev=%.4f next=%.4f", prev.Lift, next.Lift)
	}
	settled := next
	for range 75 {
		settled = a.Update(16 * time.Millisecond)
	}
	if math.Abs(settled.Lift) >= 0.015 {
		t.Fatalf("expected lift to settle near resting, got %.4f", settled.Lift)
	}
}

func TestAnimatorReducedMotionSuppressesMovement(t *testing.T) {
	a := NewAnimator(1, Working)
	a.SetReducedMotion(true)
	a.SetState(NeedsYou)
	a.SetHover(true)
	a.SetLook(1, -1)
	a.TriggerTap()
	a.TriggerCelebrate()
	var p Pose
	for range 30 {
		p = a.Update(16 * time.Millisecond)
	}
	if p.Lift != 0 || p.ShiftX != 0 || p.Tilt != 0 || p.ScaleX != 1 || p.ScaleY != 1 || p.LookX != 0 || p.LookY != 0 {
		t.Fatalf("reduced motion leaked movement: %+v", p)
	}
	if p.Alert <= 0.5 || p.Halo <= 0.3 {
		t.Fatalf("reduced motion dropped state cue: Alert=%.2f Halo=%.2f", p.Alert, p.Halo)
	}
}

func TestAnimatorNoEdgeClipAndPremultipliedAcrossSweep(t *testing.T) {
	states := []State{Working, NeedsYou, Done, Blocked, Failed}
	looks := [][2]float64{{-1, -1}, {1, 1}, {0, 0}}
	for _, shape := range []int{0, 1} {
		for _, size := range []int{56, 70} {
			a := NewAnimator(shape, Working)
			for _, st := range states {
				a.SetState(st)
				for _, hover := range []bool{true, false} {
					a.SetHover(hover)
					for _, lk := range looks {
						a.SetLook(lk[0], lk[1])
						a.TriggerTap()
						a.TriggerCelebrate()
						pose := a.Update(16 * time.Millisecond)
						img := Render(Pet{Mark: testMark, Label: "X", Shape: shape, State: st, Pose: &pose}, size)
						for y := range size {
							for x := range size {
								i := y*img.Stride + x*4
								alpha := img.Pix[i+3]
								for c := range 3 {
									if img.Pix[i+c] > alpha {
										t.Fatalf("shape %d size %d %s: channel %d (%d) > alpha (%d)", shape, size, st, c, img.Pix[i+c], alpha)
									}
								}
								if alpha > 32 && (y == 0 || y == size-1 || x == 0 || x == size-1) {
									t.Fatalf("shape %d size %d %s: edge clip at (%d,%d) alpha=%d pose=%+v", shape, size, st, x, y, alpha, pose)
								}
							}
						}
					}
				}
			}
		}
	}
}

func TestAnimatorCompanionsDesynchronized(t *testing.T) {
	clawd := NewAnimator(0, Working)
	dot := NewAnimator(1, Working)
	var pc, pd Pose
	for range 94 {
		pc = clawd.Update(16 * time.Millisecond)
		pd = dot.Update(16 * time.Millisecond)
	}
	if pc == pd {
		t.Fatalf("expected desynchronized poses after 1.5s, got identical %+v", pc)
	}
}

func TestQuotaRingRendersColorsAndNoEdgeClip(t *testing.T) {
	for _, shape := range []int{0, 1} {
		plain := frameHash(Pet{Mark: testMark, Label: "X", Shape: shape, State: Working}, 56)
		defaultOff := frameHash(Pet{Mark: testMark, Label: "X", Shape: shape, State: Working, QuotaKnown: false, QuotaUsed: 42}, 56)
		if plain != defaultOff {
			t.Fatalf("shape %d: QuotaKnown=false changed frame", shape)
		}
		for _, st := range []State{Working, NeedsYou} {
			for _, size := range []int{56, 70} {
				for _, used := range []float64{15, 78, 95} {
					for _, stale := range []bool{false, true} {
						p := Pet{Mark: testMark, Label: "X", Shape: shape, State: st, Phase: 0.175, QuotaKnown: true, QuotaUsed: used, QuotaStale: stale}
						img := Render(p, size)
						if sha256.Sum256(img.Pix) == frameHash(Pet{Mark: testMark, Label: "X", Shape: shape, State: Working}, size) {
							t.Fatalf("shape %d size %d used %.0f stale=%t: ring had no effect", shape, size, used, stale)
						}
						for y := range size {
							for x := range size {
								i := y*img.Stride + x*4
								alpha := img.Pix[i+3]
								for c := range 3 {
									if img.Pix[i+c] > alpha {
										t.Fatalf("shape %d size %d used %.0f: channel %d (%d) > alpha (%d)", shape, size, used, c, img.Pix[i+c], alpha)
									}
								}
								if alpha > 32 && (y == 0 || y == size-1 || x == 0 || x == size-1) {
									t.Fatalf("shape %d size %d used %.0f: ring edge clip at (%d,%d) alpha=%d", shape, size, used, x, y, alpha)
								}
							}
						}
					}
				}
			}
		}
	}
}

func TestRenderPoseScaleAndOpacity(t *testing.T) {
	for _, shape := range []int{0, 1} {
		pose := Pose{ScaleX: 1, ScaleY: 1, Scale: 0.45, Opacity: 0.7}
		img := Render(Pet{Mark: testMark, Label: "X", Shape: shape, State: Working, Pose: &pose}, 56)
		centerOpaque := 0
		for y := range 56 {
			for x := range 56 {
				i := y*img.Stride + x*4
				a := img.Pix[i+3]
				for c := range 3 {
					if img.Pix[i+c] > a {
						t.Fatalf("shape %d: premultiplied violation (%d > %d)", shape, img.Pix[i+c], a)
					}
				}
				if a > 32 && (y == 0 || y == 55 || x == 0 || x == 55) {
					t.Fatalf("shape %d: edge clip at (%d,%d)", shape, x, y)
				}
				if x >= 16 && x < 40 && y >= 16 && y < 40 && a > 20 {
					centerOpaque++
				}
				if (x < 6 || x >= 50 || y < 6 || y >= 50) && a > 5 {
					t.Fatalf("shape %d: outer border not transparent at (%d,%d) a=%d", shape, x, y, a)
				}
			}
		}
		if centerOpaque < 20 {
			t.Fatalf("shape %d: scaled pet empty in center (%d)", shape, centerOpaque)
		}
	}
}

func TestAnimatorDraggingDangle(t *testing.T) {
	a := NewAnimator(1, Working)
	a.SetDragging(true, 900)
	var p Pose
	for range 10 {
		p = a.Update(16 * time.Millisecond)
	}
	if !a.NeedsFastTick() {
		t.Fatal("dragging must request fast tick")
	}
	if p.Lift <= 0.02 {
		t.Fatalf("expected dangle lift > 0.02, got %.4f", p.Lift)
	}
	if p.Tilt >= -0.02 {
		t.Fatalf("expected negative tilt on +vx drag, got %.4f", p.Tilt)
	}
	if p.Alert <= 0.5 {
		t.Fatalf("expected alert > 0.5 while dragged, got %.4f", p.Alert)
	}
	a.SetDragging(false, 0)
	for range 60 {
		p = a.Update(16 * time.Millisecond)
	}
	if math.Abs(p.Lift) >= 0.02 || math.Abs(p.Tilt) >= 0.02 {
		t.Fatalf("expected settle after release, got Lift=%.4f Tilt=%.4f", p.Lift, p.Tilt)
	}
}
