//go:build ignore

// Writes the vectors that check the Rust sketches against the Go ones (package sketch):
//
//	go run rust/testdata/sketch_vectors.go > rust/testdata/sketch-go.txt
//
// Run from the repository root. Each line is one sketch that was fed, and what Go answered:
//
//	hll P N SHA256 ESTIMATE          keys key-0 to key-(N-1) into a sketch of precision P: the digest of its bytes
//	hllraw P N HEX                   the same sketch's bytes, for the small precisions
//	hllmerge P N M SHA256 ESTIMATE   keys 0 to N-1 in one sketch and N/2 to N/2+M-1 in another, merged
//	lat SEED N COUNT UPPERS          N samples made from SEED: the count, and the percentiles -1 to 101
//	latmerge SEED N SEED N COUNT UPPERS   two such histograms, merged
//	hot WIDTH HALFLIFE EVENTS TAKEN AT TOP   events NAME@NANOSECONDS into one bucket: what Observe returned for
//	                                 each, and Top(10) at AT as NAME=SCORE
//	hotk WIDTH HALFLIFE EVENTS TAKEN AT K TOP   the same with Top(K), K below what the bucket holds, and names
//	                                 of more than one byte each
//	hottie WIDTH HALFLIFE EVENTS AT A,B TOP   events after which name A or name B has left the bucket, whichever
//	                                 has the lower score by the last bit of a power: either is right
//	hllbad -HEX- VERDICT             bytes given to UnmarshalBinary: ok or refused
//	latfull COUNT OBSERVED MERGED EMPTY UPPERS   a histogram of 2^64-1 samples: whether it took a sample, a
//	                                 histogram of one sample, and an empty one
//
// A number that is computed with a logarithm or a power is written with ten digits, nine of them after the point
// (%.9e): its last bits differ between processors, where Go joins a multiplication and an addition into one
// instruction on some. What is written is therefore within five parts in ten thousand million of what Go computed.
package main

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"runtime"
	"strings"
	"time"

	"github.com/rodriveracom/dostoevsky/sketch"
)

func next(x *uint64) uint64 {
	*x = *x*6364136223846793005 + 1442695040888963407
	return *x
}

func filled(p uint8, from, to int) *sketch.HyperLogLog {
	h, err := sketch.NewHyperLogLog(p)
	if err != nil {
		panic(err)
	}
	for i := from; i < to; i++ {
		h.Add([]byte(fmt.Sprintf("key-%d", i)))
	}
	return h
}

func bytesOf(h *sketch.HyperLogLog) []byte {
	raw, err := h.MarshalBinary()
	if err != nil {
		panic(err)
	}
	return raw
}

func observed(seed uint64, n int) *sketch.LatencyHistogram {
	h := &sketch.LatencyHistogram{}
	x := seed
	for i := 0; i < n; i++ {
		v := next(&x)
		d := int64((v >> 1) >> (v >> 58))
		if i%17 == 16 {
			d = -d - 1
		}
		h.Observe(time.Duration(d))
	}
	return h
}

func uppers(h *sketch.LatencyHistogram) string {
	var out []string
	for p := -1; p <= 101; p++ {
		if d, ok := h.PercentileUpper(p); ok {
			out = append(out, fmt.Sprint(int64(d)))
		} else {
			out = append(out, "none")
		}
	}
	return strings.Join(out, ",")
}

func seen(taken bool) string {
	if taken {
		return "1"
	}
	return "0"
}

func ranked(h *sketch.HotTopics, k int, at int64) string {
	var top []string
	for _, t := range h.Top(k, time.Unix(0, at)) {
		top = append(top, fmt.Sprintf("%s=%.9e", t.Topic, t.Score))
	}
	return strings.Join(top, ";")
}

func oneBucket(halfLife time.Duration) *sketch.HotTopics {
	h, err := sketch.NewHotTopics(1, 8, halfLife)
	if err != nil {
		panic(err)
	}
	return h
}

func main() {
	fmt.Printf("# written by %s with rust/testdata/sketch_vectors.go; do not edit\n", runtime.Version())
	for _, p := range []uint8{4, 5, 8, 14, 18} {
		for _, n := range []int{0, 1, 10, 1000, 20000, 300000} {
			h := filled(p, 0, n)
			fmt.Printf("hll %d %d %x %.9e\n", p, n, sha256.Sum256(bytesOf(h)), h.Estimate())
			if p <= 5 {
				fmt.Printf("hllraw %d %d %x\n", p, n, bytesOf(h))
			}
		}
		for _, sizes := range [][2]int{{0, 0}, {10, 0}, {1000, 1000}, {20000, 5}, {7, 90000}} {
			a, b := filled(p, 0, sizes[0]), filled(p, sizes[0]/2, sizes[0]/2+sizes[1])
			if err := a.Merge(b); err != nil {
				panic(err)
			}
			fmt.Printf("hllmerge %d %d %d %x %.9e\n", p, sizes[0], sizes[1], sha256.Sum256(bytesOf(a)), a.Estimate())
		}
	}

	for _, run := range [][2]uint64{{1, 0}, {2, 1}, {3, 2}, {4, 16}, {5, 17}, {6, 100}, {7, 101}, {8, 1000}, {9, 4096}, {10, 50000}} {
		h := observed(run[0], int(run[1]))
		fmt.Printf("lat %d %d %d %s\n", run[0], run[1], h.Count(), uppers(h))
	}
	for _, run := range [][4]uint64{{11, 0, 12, 0}, {13, 5, 14, 0}, {15, 300, 16, 700}, {17, 9999, 18, 1}} {
		a, b := observed(run[0], int(run[1])), observed(run[2], int(run[3]))
		if !a.Merge(b) {
			panic("a merge was refused")
		}
		fmt.Printf("latmerge %d %d %d %d %d %s\n", run[0], run[1], run[2], run[3], a.Count(), uppers(a))
	}

	// One bucket, so that what the sketch does is not a matter of its seed: every name meets every other.
	names := []string{"t0", "t1", "t2", "t3", "t4", "t5", "t6", "", "longer-than-wide"}
	for run := uint64(0); run < 40; run++ {
		x := 100 + run
		halfLife := []time.Duration{time.Nanosecond, 50 * time.Microsecond, time.Second, time.Hour}[run%4]
		h, err := sketch.NewHotTopics(1, 8, halfLife)
		if err != nil {
			panic(err)
		}
		// The first runs know few names, so that nothing leaves; the later ones know more than the bucket holds.
		known := uint64(3 + run%7)
		at := int64(1_000_000_000)
		var events, taken []string
		for i := 0; i < int(5+run*3); i++ {
			v := next(&x)
			name := names[(v>>40)%known]
			// Time mostly goes on, by up to about four half-lives, and sometimes back.
			step := int64((v >> 20) % uint64(4*halfLife+1))
			if (v>>12)%8 == 0 {
				step = -step
			}
			at += step
			events = append(events, fmt.Sprintf("%s@%d", name, at))
			if h.Observe(name, time.Unix(0, at)) {
				taken = append(taken, "1")
			} else {
				taken = append(taken, "0")
			}
		}
		for _, later := range []int64{0, int64(halfLife), -int64(halfLife)} {
			var top []string
			for _, t := range h.Top(10, time.Unix(0, at+later)) {
				top = append(top, fmt.Sprintf("%s=%.9e", t.Topic, t.Score))
			}
			fmt.Printf("hot 8 %d %s %s %d %s\n", int64(halfLife), strings.Join(events, ";"), strings.Join(taken, ""), at+later, strings.Join(top, ";"))
		}
	}

	// Names of more than one byte, and fewer asked of Top than the bucket holds, so that one name puts another out
	// of the ranking. The last two names are longer than the bucket takes.
	wide := []string{"é", "éa", "日本", "ab", "aé", "z", "éééé", "ééééa", "日本語"}
	for run := uint64(0); run < 12; run++ {
		x := 500 + run
		halfLife := []time.Duration{time.Nanosecond, 50 * time.Microsecond, time.Second, time.Hour}[run%4]
		h := oneBucket(halfLife)
		known := 4 + run%6
		at := int64(1_000_000_000)
		var events, taken []string
		for i := 0; i < int(30+run*5); i++ {
			v := next(&x)
			name := wide[(v>>40)%known]
			at += int64((v >> 20) % uint64(4*halfLife+1))
			events = append(events, fmt.Sprintf("%s@%d", name, at))
			taken = append(taken, seen(h.Observe(name, time.Unix(0, at))))
		}
		for k := 1; k <= 3; k++ {
			when := at + int64(k-2)*int64(halfLife)
			fmt.Printf("hotk 8 %d %s %s %d %d %s\n", int64(halfLife), strings.Join(events, ";"), strings.Join(taken, ""), when, k, ranked(h, k, when))
		}
	}
	// Four names seen once at one instant have one score, to the bit: the ranking is by the bytes of the names.
	for _, halfLife := range []time.Duration{time.Second, time.Hour} {
		h := oneBucket(halfLife)
		at := int64(1_000_000_000)
		var events, taken []string
		for _, name := range []string{"z", "é", "ab", "aé"} {
			events = append(events, fmt.Sprintf("%s@%d", name, at))
			taken = append(taken, seen(h.Observe(name, time.Unix(0, at))))
		}
		for k := 1; k <= 4; k++ {
			for _, when := range []int64{at, at + int64(halfLife)/3} {
				fmt.Printf("hotk 8 %d %s %s %d %d %s\n", int64(halfLife), strings.Join(events, ";"), strings.Join(taken, ""), when, k, ranked(h, k, when))
			}
		}
	}

	// A near tie. "b" is seen twice at an instant and "a" once a half-life later, so that from then on the two
	// have one score but for the last bit of a power. "c" and "d" have more. Then "p" is seen twice and takes the
	// place of the lowest, which is "a" or "b" by that bit.
	for _, halfLife := range []time.Duration{50 * time.Microsecond, time.Second, time.Hour} {
		for _, part := range []int64{3, 7, 10, 1000} {
			h := oneBucket(halfLife)
			first := int64(1_000_000_000)
			second := first + int64(halfLife)
			third := second + int64(halfLife)/part
			var events []string
			for _, e := range []struct {
				name string
				at   int64
			}{{"b", first}, {"b", first}, {"a", second}, {"c", second}, {"c", second}, {"c", second}, {"d", second}, {"d", second}, {"d", second}, {"p", third}, {"p", third}} {
				h.Observe(e.name, time.Unix(0, e.at))
				events = append(events, fmt.Sprintf("%s@%d", e.name, e.at))
			}
			fmt.Printf("hottie 8 %d %s %d a,b %s\n", int64(halfLife), strings.Join(events, ";"), third, ranked(h, 10, third))
		}
	}

	// Bytes that are no sketch, each beside bytes that are one and differ in that alone.
	zeros := func(n int) string { return strings.Repeat("00", n) }
	for _, raw := range []string{
		"", "484c4c31", "484c4c3104" + zeros(16), "484c4c3204" + zeros(16), "484c4c3103" + zeros(8),
		"484c4c3113" + zeros(16), "484c4c3104" + zeros(15), "484c4c3104" + zeros(17),
		"484c4c3104" + zeros(15) + "3d", "484c4c3104" + zeros(15) + "3e",
		"484c4c3105" + zeros(31) + "3c", "484c4c3105" + zeros(31) + "3d",
	} {
		data, err := hex.DecodeString(raw)
		if err != nil {
			panic(err)
		}
		var h sketch.HyperLogLog
		verdict := "ok"
		if h.UnmarshalBinary(data) != nil {
			verdict = "refused"
		}
		fmt.Printf("hllbad -%s- %s\n", raw, verdict)
	}

	// A counter that is full: 2^64-1 samples, made by merging the powers of two, takes no sample and no merge but
	// an empty one.
	one := &sketch.LatencyHistogram{}
	one.Observe(1000)
	full, power := *one, *one
	for i := 1; i < 64; i++ {
		double := power
		if !power.Merge(&double) || !full.Merge(&power) {
			panic("a merge below the limit was refused")
		}
	}
	observedOne, mergedOne, mergedNone := full.Observe(1), full.Merge(one), full.Merge(&sketch.LatencyHistogram{})
	fmt.Printf("latfull %d %t %t %t %s\n", full.Count(), observedOne, mergedOne, mergedNone, uppers(&full))
}
