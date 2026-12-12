package scaler

import (
	"reflect"
	"strings"
	"testing"
	"time"
)

var epoch = time.Date(2026, 12, 12, 0, 0, 0, 0, time.UTC)

func config() Config {
	return Config{Capacity: 4, Max: 10, Window: time.Minute, MaxSignalAge: time.Second * 10}
}
func check(t *testing.T, s *Scaler, c Config, d Demand, at time.Time, want int) {
	t.Helper()
	got, err := s.Recommend("pool", c, d, at)
	if err != nil || got != want {
		t.Fatalf("got %d, %v; want %d", got, err, want)
	}
}
func TestRecommendations(t *testing.T) {
	for _, tt := range []struct {
		name                                 string
		running, waiting, current, max, want int
	}{
		{"wake", 0, 1, 0, 10, 1}, {"empty", 0, 0, 0, 10, 0},
		{"stabilized decrease", 0, 8, 3, 10, 2}, {"equal", 0, 12, 3, 10, 3},
		{"quota", 0, 24, 3, 10, 5}, {"max", 0, 24, 3, 4, 4},
		{"running floor", 24, 0, 8, 10, 6}, {"queued can decrease", 0, 24, 8, 10, 5},
	} {
		t.Run(tt.name, func(t *testing.T) {
			c := config()
			c.Max = tt.max
			s := new(Scaler)
			d := Demand{Running: tt.running, Waiting: tt.waiting, Current: tt.current, QuotaSlots: 20, ObservedAt: epoch}
			// An initial lower recommendation must first cover the window.
			if tt.waiting == 8 {
				check(t, s, c, d, epoch, 3)
			}
			// Seed the window without asserting a first decrease.
			if _, err := s.Recommend("pool", c, d, epoch); err != nil {
				t.Fatal(err)
			}
			d.ObservedAt = epoch.Add(c.Window)
			check(t, s, c, d, d.ObservedAt, tt.want)
		})
	}
}
func TestIdleAndHistory(t *testing.T) {
	c := config()
	s := new(Scaler)
	d := Demand{Current: 2, QuotaSlots: 40, ObservedAt: epoch}
	check(t, s, c, d, epoch, 2)
	d.ObservedAt = epoch.Add(c.Window - time.Nanosecond)
	check(t, s, c, d, d.ObservedAt, 2)
	d.ObservedAt = epoch.Add(c.Window)
	check(t, s, c, d, d.ObservedAt, 0)
	// A new higher recommendation increases immediately, even mid-window.
	d.Current = 0
	d.Waiting = 12
	d.ObservedAt = epoch.Add(c.Window + time.Second)
	check(t, s, c, d, d.ObservedAt, 3)
}
func TestHighestInWindow(t *testing.T) {
	c := config()
	s := new(Scaler)
	d := Demand{Current: 4, Waiting: 12, QuotaSlots: 40, ObservedAt: epoch}
	check(t, s, c, d, epoch, 4)
	d.Waiting = 4
	d.ObservedAt = epoch.Add(c.Window / 2)
	check(t, s, c, d, d.ObservedAt, 4)
	d.ObservedAt = epoch.Add(c.Window)
	check(t, s, c, d, d.ObservedAt, 3)
	// Old high expires at the exact next sample boundary.
	d.ObservedAt = epoch.Add(c.Window + c.Window/2)
	check(t, s, c, d, d.ObservedAt, 1)
}
func TestSafetyHolds(t *testing.T) {
	for _, kind := range []string{"stale", "untimestamped", "long", "future"} {
		t.Run(kind, func(t *testing.T) {
			c := config()
			s := new(Scaler)
			d := Demand{Current: 8, QuotaSlots: 20, ObservedAt: epoch}
			check(t, s, c, d, epoch, 8)
			now := epoch.Add(c.Window)
			switch kind {
			case "untimestamped":
				d.ObservedAt = time.Time{}
			case "long":
				d.ObservedAt = now
				d.RunningLongJobs = 1
			case "future":
				d.ObservedAt = now.Add(time.Second)
			}
			check(t, s, c, d, now, 8)
			// Freshness never delays a capped increase.
			d.Current = 0
			d.Waiting = 100
			check(t, s, c, d, now, 5)
		})
	}
}
func TestOCIIndependent(t *testing.T) {
	s := new(Scaler)
	c := config()
	c.Min = 2
	for _, at := range []time.Time{epoch, epoch.Add(c.Window)} {
		for _, busy := range []bool{false, true} {
			e := OCIEntry{Revision: "idle", WarmReplicaCap: 2, Demand: Demand{Current: 2, QuotaSlots: 40, ObservedAt: at}}
			want := 2
			if busy {
				e.Revision = "busy"
				e.Demand.Waiting = 40
			} else if at != epoch {
				want = 0
			}
			got, err := s.RecommendOCI(c, e, at)
			if err != nil || got != want {
				t.Fatalf("%+v: got %d %v want %d", e, got, err, want)
			}
		}
	}
}
func TestInvalidConfig(t *testing.T) {
	for _, change := range []func(*Config){func(c *Config) { c.Capacity = 0 }, func(c *Config) { c.Min = 11 }, func(c *Config) { c.Min = -1 }, func(c *Config) { c.Window = 0 }, func(c *Config) { c.MaxSignalAge = 0 }, func(c *Config) { c.Window = -1 }, func(c *Config) { c.MaxSignalAge = -1 }} {
		c := config()
		change(&c)
		s := new(Scaler)
		got, err := s.Recommend("pool", c, Demand{}, epoch)
		if err == nil || got != 0 || len(s.pools) != 0 {
			t.Fatalf("invalid config accepted: %+v", c)
		}
	}
}
func TestInputContainsOnlyExecutionDemand(t *testing.T) {
	typ := reflect.TypeFor[Demand]()
	for i := 0; i < typ.NumField(); i++ {
		for _, word := range []string{"message", "delivery", "connection"} {
			if strings.Contains(strings.ToLower(typ.Field(i).Name), word) {
				t.Fatal(typ.Field(i).Name)
			}
		}
	}
}
func TestResetAndInvalidInput(t *testing.T) {
	c := config()
	s := new(Scaler)
	d := Demand{Current: 2, QuotaSlots: 40, ObservedAt: epoch}
	check(t, s, c, d, epoch, 2)
	if _, err := s.Recommend("pool", c, d, epoch.Add(-time.Second)); err == nil {
		t.Fatal("accepted backward time")
	}
	d.Waiting = -1
	if _, err := s.Recommend("pool", c, d, epoch); err == nil {
		t.Fatal("accepted negative demand")
	}
	d.Waiting = 0
	c.Window *= 2
	d.ObservedAt = epoch.Add(time.Minute)
	check(t, s, c, d, d.ObservedAt, 2)
}

func TestMinimumAndOverflow(t *testing.T) {
	c := config()
	c.Min = 2
	check(t, new(Scaler), c, Demand{QuotaSlots: 40}, epoch, 2)
	// Quota caps also apply when min exceeds the quota budget.
	check(t, new(Scaler), c, Demand{QuotaSlots: 4}, epoch, 1)
	largest := int(^uint(0) >> 1)
	c.Capacity = 1
	check(t, new(Scaler), c, Demand{Running: largest, Waiting: largest, QuotaSlots: largest}, epoch, 10)
}

func TestFreshnessBoundaryAndFloor(t *testing.T) {
	c := config()
	s := new(Scaler)
	d := Demand{Current: 8, Running: 24, QuotaSlots: 20, ObservedAt: epoch}
	check(t, s, c, d, epoch, 8)
	now := epoch.Add(c.Window)
	d.ObservedAt = now.Add(-c.MaxSignalAge)
	check(t, s, c, d, now, 6)
	d.ObservedAt = d.ObservedAt.Add(-time.Nanosecond)
	check(t, s, c, d, now, 8)
}
