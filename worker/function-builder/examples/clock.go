package main

import (
	"fmt"
	"time"
)

// Read before the call: nothing from the build may be kept here.
var early = time.Now()

// Main is a clock probe: every customary "now" call, as milliseconds since 1970 (UTC).
func Main(p map[string]any) (any, error) {
	now := time.Now()
	local := time.Date(now.Year(), now.Month(), now.Day(), now.Hour(), now.Minute(), now.Second(),
		now.Nanosecond(), time.UTC)
	dates := []int64{time.Now().UnixMilli(), now.UTC().UnixMilli(), local.UnixMilli()}
	start := time.Now()
	fmt.Println("tick") // The test's host takes 30 ms to accept this line.
	steady := []float64{0}
	for i := 0; i < 20; i++ {
		steady = append(steady, float64(time.Since(start).Nanoseconds())/1e6)
	}
	return map[string]any{"dates": dates, "steady": steady, "early": early.UnixMilli()}, nil
}
