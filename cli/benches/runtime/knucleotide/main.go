package main

import (
	"bufio"
	"fmt"
	"os"
	"sort"
)

const (
	IM = 139968
	IA = 3877
	IC = 29573
)

var last int64 = 42

func rnd(max float64) float64 {
	last = (last*IA + IC) % IM
	return max * float64(last) / IM
}

// generate builds the fasta ">THREE" sequence for n, uppercased: the RNG
// first advances past the 3n draws of the ">TWO" section.
func generate(n int) []byte {
	sym := "ACGT"
	p := []float64{0.3029549426680, 0.1979883004921, 0.1975473066391, 0.3015094502008}
	cp := make([]float64, 4)
	cum := 0.0
	for i, x := range p {
		cum += x
		cp[i] = cum
	}
	for i := 0; i < 3*n; i++ {
		rnd(1.0)
	}
	s := make([]byte, 5*n)
	for i := range s {
		r := rnd(1.0)
		j := 0
		for j < 3 && r >= cp[j] {
			j++
		}
		s[i] = sym[j]
	}
	return s
}

func code(c byte) uint64 {
	switch c {
	case 'A':
		return 0
	case 'C':
		return 1
	case 'G':
		return 2
	}
	return 3
}

func count(s []byte, k int) map[uint64]uint32 {
	m := make(map[uint64]uint32)
	mask := uint64(1)<<(2*uint(k)) - 1
	if k == 32 {
		mask = ^uint64(0)
	}
	var key uint64
	for i, c := range s {
		key = ((key << 2) | code(c)) & mask
		if i+1 >= k {
			m[key]++
		}
	}
	return m
}

type item struct {
	key   uint64
	count uint32
}

func frequencies(out *bufio.Writer, s []byte, k int) {
	m := count(s, k)
	items := make([]item, 0, len(m))
	for key, c := range m {
		items = append(items, item{key, c})
	}
	sort.Slice(items, func(a, b int) bool {
		if items[a].count != items[b].count {
			return items[a].count > items[b].count
		}
		return items[a].key < items[b].key
	})
	total := float64(len(s) - k + 1)
	for _, it := range items {
		name := make([]byte, k)
		for j := 0; j < k; j++ {
			name[j] = "ACGT"[(it.key>>(2*uint(k-1-j)))&3]
		}
		fmt.Fprintf(out, "%s %.3f\n", name, 100.0*float64(it.count)/total)
	}
	fmt.Fprintln(out)
}

func specific(out *bufio.Writer, s []byte, pattern string) {
	m := count(s, len(pattern))
	var key uint64
	for i := 0; i < len(pattern); i++ {
		key = (key << 2) | code(pattern[i])
	}
	fmt.Fprintf(out, "%d\t%s\n", m[key], pattern)
}

func main() {
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	s := generate(2500000)
	frequencies(out, s, 1)
	frequencies(out, s, 2)
	for _, p := range []string{"GGT", "GGTA", "GGTATT", "GGTATTTTAATT", "GGTATTTTAATTTATAGT"} {
		specific(out, s, p)
	}
}
