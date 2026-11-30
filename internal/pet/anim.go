// Package pet animation rig: spring physics, blinks, breathing, gaze, and
// reduced-motion state synthesis for Clawd and ChatGPT Dot.
package pet

import (
	"math"
	"time"
)

// Pose describes the instantaneous articulated frame for either companion.
type Pose struct {
	Lift, ShiftX, ScaleX, ScaleY, Tilt, Hop float64
	Scale, Opacity                          float64
	LookX, LookY, Blink, Alert, Excited     float64
	ArmRaise, Step, FaceLagX, FaceLagY      float64
	BowLag                                  float64
	Halo, Hover                             float64
}

type spring struct {
	pos, vel, duration, bounce float64
}

func (s *spring) step(target, dt float64) {
	if dt < 0 {
		dt = 0
	} else if dt > 0.05 {
		dt = 0.05
	}
	if s.duration <= 0 || dt == 0 {
		s.pos = target
		s.vel = 0
		return
	}
	omega := 2 * math.Pi / s.duration
	zeta := 1 - s.bounce
	if zeta < 0 {
		zeta = 0
	}
	k := omega * omega
	c := 2 * zeta * omega

	steps := int(math.Ceil(dt / (1.0 / 120.0)))
	if steps < 1 {
		steps = 1
	}
	h := dt / float64(steps)
	for range steps {
		s.vel += (k*(target-s.pos) - c*s.vel) * h
		s.pos += s.vel * h
	}
	if math.Abs(target-s.pos) < 1e-4 && math.Abs(s.vel) < 1e-4 {
		s.pos = target
		s.vel = 0
	}
}

func (s *spring) active(target float64) bool {
	return math.Abs(target-s.pos) >= 1e-4 || math.Abs(s.vel) >= 1e-4
}

var blinkIntervals = [6]float64{3.4, 4.9, 3.8, 5.6, 4.2, 6.1}

// Animator drives one pet sprite with continuous spring transitions.
type Animator struct {
	shape        int
	state        State
	reduced      bool
	hovered      bool
	dragging     bool
	dragVX       float64
	elapsed      float64
	stateAge     float64
	hoverAge     float64
	lastHoverPop float64

	lookTargetX, lookTargetY float64

	blinkTimer  float64
	blinkClock  float64
	blinkCount  int
	inBlink     bool
	doubleBlink bool

	lift     spring
	shiftX   spring
	scaleX   spring
	scaleY   spring
	tilt     spring
	lookX    spring
	lookY    spring
	faceLagX spring
	faceLagY spring
	bowLag   spring
	alert    spring
	excited  spring
	halo     spring
	hover    spring

	pose      Pose
	prevQuant [16]int32
	changed   bool
	fastTick  bool
}

// NewAnimator constructs an Animator with per-character phase desynchronization.
func NewAnimator(shape int, initial State) *Animator {
	a := &Animator{
		shape:        shape,
		state:        initial,
		lastHoverPop: -1,
		lift:         spring{duration: 0.48, bounce: 0.24},
		shiftX:       spring{duration: 0.42, bounce: 0.16},
		scaleX:       spring{pos: 1, duration: 0.36, bounce: 0.26},
		scaleY:       spring{pos: 1, duration: 0.36, bounce: 0.26},
		tilt:         spring{duration: 0.45, bounce: 0.18},
		lookX:        spring{duration: 0.24, bounce: 0.0},
		lookY:        spring{duration: 0.24, bounce: 0.0},
		faceLagX:     spring{duration: 0.52, bounce: 0.28},
		faceLagY:     spring{duration: 0.52, bounce: 0.28},
		bowLag:       spring{duration: 0.50, bounce: 0.28},
		alert:        spring{duration: 0.18, bounce: 0.0},
		excited:      spring{duration: 0.22, bounce: 0.12},
		halo:         spring{duration: 0.18, bounce: 0.0},
		hover:        spring{duration: 0.18, bounce: 0.0},
		changed:      true,
	}
	if shape == 0 {
		a.elapsed = 0
		a.blinkTimer = 2.6
	} else {
		a.elapsed = 1.73
		a.blinkTimer = 3.9
	}
	switch initial {
	case NeedsYou:
		a.alert.pos = 1
		a.halo.pos = 0.44
	case Blocked:
		a.alert.pos = 1
		a.halo.pos = 0.12
	case Failed:
		a.lift.pos = -0.020
		a.scaleY.pos = 0.95
		a.scaleX.pos = 1.03
	}
	a.pose = Pose{
		Lift:   a.lift.pos,
		ScaleX: a.scaleX.pos,
		ScaleY: a.scaleY.pos,
		Alert:  a.alert.pos,
		Halo:   a.halo.pos,
	}
	a.prevQuant = quantizePose(a.pose)
	return a
}

// SetState transitions cleanly between agent lifecycle states.
func (a *Animator) SetState(st State) {
	if st == a.state {
		return
	}
	a.state = st
	a.stateAge = 0
	if a.reduced {
		return
	}
	switch st {
	case Done:
		a.TriggerCelebrate()
	case NeedsYou:
		a.scaleY.vel += 0.8
		a.scaleX.vel -= 0.5
	case Failed:
		a.lift.vel -= 0.15
	}
}

// SetHover triggers a welcome perk when hovering starts after a short cooldown.
func (a *Animator) SetHover(hovered bool) {
	if hovered && !a.hovered && !a.reduced && a.elapsed-a.lastHoverPop > 0.35 {
		a.lift.vel += 0.38
		a.scaleY.vel += 0.65
		a.scaleX.vel -= 0.40
		a.bowLag.vel += 2.2
		a.lastHoverPop = a.elapsed
	}
	if hovered != a.hovered {
		a.hoverAge = 0
	}
	a.hovered = hovered
}

// SetLook stores normalized cursor gaze clamped inside the unit circle.
func (a *Animator) SetLook(x, y float64) {
	if math.IsNaN(x) || math.IsInf(x, 0) {
		x = 0
	}
	if math.IsNaN(y) || math.IsInf(y, 0) {
		y = 0
	}
	if mag := math.Hypot(x, y); mag > 1 {
		x /= mag
		y /= mag
	}
	a.lookTargetX = x
	a.lookTargetY = y
}

// SetReducedMotion toggles static accessible rendering.
func (a *Animator) SetReducedMotion(reduced bool) {
	a.reduced = reduced
}

// SetDragging toggles picked-up dangle and horizontal inertia tilt.
func (a *Animator) SetDragging(dragging bool, vx float64) {
	a.dragging = dragging
	a.dragVX = vx
}

// TriggerTap applies a tactile press squash impulse.
func (a *Animator) TriggerTap() {
	if a.reduced {
		return
	}
	a.scaleY.vel -= 1.8
	a.scaleX.vel += 1.4
	a.lift.vel -= 0.25
	a.bowLag.vel -= 2.0
}

// TriggerCelebrate applies a one-shot joyful hop impulse.
func (a *Animator) TriggerCelebrate() {
	if a.reduced {
		return
	}
	a.lift.vel += 1.35
	a.scaleY.vel += 1.3
	a.scaleX.vel -= 0.7
	a.bowLag.vel += 3.2
	a.excited.pos = math.Max(a.excited.pos, 0.9)
}

// Update advances springs, blink cycle, and ambient motion by dt.
func (a *Animator) Update(dt time.Duration) Pose {
	dtSec := dt.Seconds()
	if dtSec < 0 {
		dtSec = 0
	} else if dtSec > 0.05 {
		dtSec = 0.05
	}
	a.elapsed += dtSec
	a.stateAge += dtSec
	a.hoverAge += dtSec

	if a.reduced {
		p := Pose{ScaleX: 1, ScaleY: 1}
		switch a.state {
		case NeedsYou:
			p.Alert = 1
			p.Halo = 0.48
		case Blocked:
			p.Alert = 1
			p.Halo = 0.18
		}
		q := quantizePose(p)
		a.changed = q != a.prevQuant
		a.prevQuant = q
		a.pose = p
		a.fastTick = false
		return p
	}

	blinkVal := 0.0
	if a.state == Failed {
		a.inBlink = false
		a.blinkClock = 0
		a.doubleBlink = false
	} else {
		if !a.inBlink {
			a.blinkTimer -= dtSec
			if a.blinkTimer <= 0 {
				a.inBlink = true
				a.blinkClock = 0
				a.blinkCount++
				a.doubleBlink = a.blinkCount%5 == 0
			}
		}
		if a.inBlink {
			a.blinkClock += dtSec
			switch {
			case a.blinkClock < 0.055:
				u := clamp01(a.blinkClock / 0.055)
				v := 1 - u
				blinkVal = 1 - v*v*v
			case a.blinkClock < 0.075:
				blinkVal = 1.0
			case a.blinkClock < 0.14:
				u := clamp01((a.blinkClock - 0.075) / 0.065)
				v := 1 - u
				blinkVal = v * v * v
			default:
				blinkVal = 0
				a.inBlink = false
				a.blinkClock = 0
				if a.doubleBlink {
					a.doubleBlink = false
					a.blinkTimer = 0.14
				} else {
					a.blinkTimer = blinkIntervals[(a.blinkCount+a.shape*3)%len(blinkIntervals)]
				}
			}
		}
	}

	period := 4.1
	if a.shape == 0 {
		period = 3.6
	}
	breath := math.Sin(a.elapsed * 2 * math.Pi / period)

	var (
		tLift, tShiftX, tTilt   float64
		tSx, tSy                float64 = 1, 1
		tLookX, tLookY          float64 = a.lookTargetX, a.lookTargetY
		tAlert, tHalo, tExcited float64
		tHover                  float64
		armRaise, step          float64
	)

	switch a.state {
	case Working:
		tLift = 0.005 * breath
		tSy = 1 + 0.024*breath
		tSx = 1 - 0.012*breath
		tShiftX = clampRange(a.lookTargetX*0.022, -0.025, 0.025)
		tTilt = a.lookTargetX * 0.055
		if a.shape != 0 {
			tTilt += 0.014 * math.Sin(a.elapsed*2*math.Pi/5.4)
		}
	case NeedsYou:
		ph := math.Mod(a.stateAge, 2.4) / 2.4
		c := arcWave(ph, 0.00, 0.10)
		h1 := arcWave(ph, 0.10, 0.34)
		l1 := arcWave(ph, 0.34, 0.44)
		h2 := arcWave(ph, 0.44, 0.66)
		l2 := arcWave(ph, 0.66, 0.76)
		hop := math.Min(1, h1+0.78*h2)
		land := math.Min(1, l1+0.85*l2)
		tLift = -0.010*c + 0.125*hop
		tSy = 1 - 0.08*c + 0.085*hop - 0.095*land
		tSx = 1 + 0.06*c - 0.045*hop + 0.075*land
		if a.shape != 0 {
			tTilt = 0.095*h1 - 0.078*h2 + a.lookTargetX*0.035
		}
		tShiftX = clampRange(a.lookTargetX*0.016, -0.020, 0.020)
		tAlert = 1.0
		tHalo = 0.44 + 0.14*pulseOf(ph)
		armRaise = hop
		step = h1 - h2
	case Blocked:
		ph := math.Mod(a.stateAge, 2.6) / 2.6
		pulse := pulseOf(ph)
		tLift = 0.026 * pulse
		tSy = 1 + 0.022*pulse
		tSx = 1 - 0.012*pulse
		tAlert = 1.0
		tHalo = 0.12 + 0.16*pulse
		tShiftX = clampRange(a.lookTargetX*0.018, -0.020, 0.020)
		tTilt = a.lookTargetX * 0.035
	case Done:
		tLift = 0.003 * breath
		tSy = 1 + 0.014*breath
		tSx = 1 - 0.007*breath
		tShiftX = clampRange(a.lookTargetX*0.016, -0.020, 0.020)
		tTilt = a.lookTargetX * 0.035
	case Failed:
		tLift = -0.020
		tSy = 0.95
		tSx = 1.03
		tTilt = 0
		tLookX = 0
		tLookY = 0
		blinkVal = 0
	}

	if a.hovered && a.state != Failed && !a.dragging {
		tHover = 1.0
		tLift += 0.022
		tSy += 0.032
		tSx -= 0.016
		tAlert = math.Max(tAlert, 0.90)
		tExcited = 1.0
	}
	if a.dragging {
		tLift = 0.055
		tSy = 1.07
		tSx = 0.94
		tTilt = clampRange(-a.dragVX*0.00018, -0.14, 0.14)
		tAlert = 1.0
		tExcited = 1.0
		tHover = 0
		step = 0.65 * math.Sin(a.elapsed*12)
	}

	a.lift.step(tLift, dtSec)
	a.shiftX.step(tShiftX, dtSec)
	a.scaleX.step(tSx, dtSec)
	a.scaleY.step(tSy, dtSec)
	a.tilt.step(tTilt, dtSec)
	a.lookX.step(tLookX, dtSec)
	a.lookY.step(tLookY, dtSec)
	a.alert.step(tAlert, dtSec)
	a.excited.step(tExcited, dtSec)
	a.halo.step(tHalo, dtSec)
	a.hover.step(tHover, dtSec)

	tFaceLagX := clampRange(a.lookX.pos*0.016+a.shiftX.vel*0.04, -0.018, 0.018)
	tFaceLagY := clampRange(-a.lift.vel*0.018, -0.016, 0.016)
	tBowLag := clampRange(a.tilt.pos*4.0+a.lift.vel*0.5, -1.0, 1.0)
	a.faceLagX.step(tFaceLagX, dtSec)
	a.faceLagY.step(tFaceLagY, dtSec)
	a.bowLag.step(tBowLag, dtSec)

	if a.state != NeedsYou && !a.dragging {
		if a.hovered && a.state != Failed {
			step = 0.5 * math.Sin(a.elapsed*7.5) * a.hover.pos
		} else {
			step = 0
		}
	}

	tiltLim := 0.11
	if a.dragging {
		tiltLim = 0.14
	}
	p := Pose{
		Lift:     clampRange(a.lift.pos, -0.03, 0.14),
		ShiftX:   clampRange(a.shiftX.pos, -0.035, 0.035),
		ScaleX:   clampRange(a.scaleX.pos, 0.88, 1.12),
		ScaleY:   clampRange(a.scaleY.pos, 0.86, 1.14),
		Tilt:     clampRange(a.tilt.pos, -tiltLim, tiltLim),
		Hop:      clamp01(a.lift.pos / 0.125),
		LookX:    clampRange(a.lookX.pos, -1, 1),
		LookY:    clampRange(a.lookY.pos, -1, 1),
		Blink:    clamp01(blinkVal),
		Alert:    clamp01(a.alert.pos),
		Excited:  clamp01(a.excited.pos),
		ArmRaise: clamp01(math.Max(armRaise, clamp01((a.lift.pos-0.045)/0.07))),
		Step:     clampRange(step, -1, 1),
		FaceLagX: clampRange(a.faceLagX.pos, -0.02, 0.02),
		FaceLagY: clampRange(a.faceLagY.pos, -0.02, 0.02),
		BowLag:   clampRange(a.bowLag.pos, -1, 1),
		Halo:     clamp01(a.halo.pos),
		Hover:    clamp01(a.hover.pos),
	}

	q := quantizePose(p)
	a.changed = q != a.prevQuant
	a.prevQuant = q
	a.pose = p

	springsMoving := springMoving(a.lift, tLift) ||
		springMoving(a.shiftX, tShiftX) ||
		springMoving(a.scaleX, tSx) ||
		springMoving(a.scaleY, tSy) ||
		springMoving(a.tilt, tTilt) ||
		springMoving(a.lookX, tLookX) ||
		springMoving(a.lookY, tLookY) ||
		springMoving(a.faceLagX, tFaceLagX) ||
		springMoving(a.faceLagY, tFaceLagY) ||
		springMoving(a.bowLag, tBowLag) ||
		springMoving(a.alert, tAlert) ||
		springMoving(a.excited, tExcited) ||
		springMoving(a.halo, tHalo) ||
		springMoving(a.hover, tHover)

	a.fastTick = a.state == NeedsYou ||
		a.dragging ||
		a.inBlink ||
		a.hovered ||
		math.Hypot(a.lookTargetX, a.lookTargetY) > 0.02 ||
		springsMoving

	return p
}

// Changed reports whether the most recent Update produced a distinct quantized Pose.
func (a *Animator) Changed() bool { return a.changed }

// NeedsFastTick reports whether the overlay should sample at 16 ms.
func (a *Animator) NeedsFastTick() bool { return a.fastTick }

// Idle reports whether the companion has settled into a low-frequency tick tier.
func (a *Animator) Idle() bool {
	return a.reduced || (!a.fastTick && (a.state == Failed || (a.state == Done && a.stateAge > 1.2)))
}

func springMoving(s spring, target float64) bool {
	return s.active(target) && (math.Abs(s.vel) > 0.008 || math.Abs(target-s.pos) > 0.004)
}

func quantizePose(p Pose) [16]int32 {
	q := func(v float64) int32 { return int32(math.Round(v * 1000)) }
	return [16]int32{
		q(p.Lift), q(p.ShiftX), q(p.ScaleX), q(p.ScaleY),
		q(p.Tilt), q(p.LookX), q(p.LookY), q(p.Blink),
		q(p.Alert), q(p.Excited), q(p.ArmRaise), q(p.Step),
		q(p.FaceLagX), q(p.Halo), q(p.Scale), q(p.Opacity),
	}
}

func clampRange(v, lo, hi float64) float64 {
	if v < lo {
		return lo
	}
	if v > hi {
		return hi
	}
	return v
}
