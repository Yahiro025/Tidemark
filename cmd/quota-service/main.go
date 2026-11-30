// Command quota-service is the headless helper Bloom spawns (as
// `agentquota.exe --quota-service`): snapshots on stdout, refresh requests on
// stdin, no window, and no widget or raster code.
package main

import (
	"flag"
	"io"
	"os"
	"time"

	"agent-quota/internal/core"
	"agent-quota/quota"
)

func main() {
	flag.Bool("quota-service", true, "run the headless quota service")
	flag.Parse()
	if err := runQuotaService(os.Stdin, os.Stdout); err != nil {
		os.Exit(1)
	}
}

// runQuotaService is the headless session: every agent reads on the 30-second
// tick, and each finished read pushes one snapshot line on w through
// s.OnChanged. NewPoller fixes the changed callback before a Service can
// exist, so the closure guards the nil and s is assigned before any Refresh
// can run it. Serve returns on shutdown or when the parent's input ends; the
// ticker stops with it. Claude Code's account-bound usage cache is checked
// between ticks by WatchClaudeConfig, which reads no provider and stops with
// the same done channel.
func runQuotaService(r io.Reader, w io.Writer) error {
	var s *quota.Service
	visible := quota.NewVisibility()
	p := quota.SystemPoller(visible.On, func() {
		if s != nil {
			s.OnChanged()
		}
	})
	s = quota.NewServiceWith(p, visible)
	done := make(chan struct{})
	go func() {
		t := time.NewTicker(quota.Tick)
		defer t.Stop()
		for {
			select {
			case <-t.C:
				p.Refresh(false)
			case <-done:
				return
			}
		}
	}()
	go quota.WatchClaudeConfig(p, done)
	err := quota.Serve(r, w, s)
	close(done)
	if err != nil {
		core.Logf("quota service: %v", err)
	}
	return err
}
