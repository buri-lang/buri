package main

import "fmt"

const (
	IM    = 139968
	IA    = 3877
	IC    = 29573
	WIDTH = 60
)

const ALU = "GGCCGGGCGCGGTGGCTCACGCCTGTAATCCCAGCACTTTGGGAGGCCGAGGCGGGCGGATCACCTGAGGTCAGGAGTTCGAGACCAGCCTGGCCAACATGG" +
	"TGAAACCCCGTCTCTACTAAAAATACAAAAATTAGCCGGGCGTGGTGGCGCGCGCCTGTAATCCCAGCTACTCGGGAGGCTGAGGCAGGAGAATCGCTTGAA" +
	"CCCGGGAGGCGGAGGTTGCAGTGAGCCGAGATCGCGCCACTGCACTCCAGCCTGGGCGACAGAGCGAGACTCCGTCTCAAAAA"

type Freq struct {
	c byte
	p float64
}

var IUB = []Freq{{'a', 0.27}, {'c', 0.12}, {'g', 0.12}, {'t', 0.27}, {'B', 0.02}, {'D', 0.02}, {'H', 0.02}, {'K', 0.02},
	{'M', 0.02}, {'N', 0.02}, {'R', 0.02}, {'S', 0.02}, {'V', 0.02}, {'W', 0.02}, {'Y', 0.02}}
var HOMO = []Freq{{'a', 0.3029549426680}, {'c', 0.1979883004921}, {'g', 0.1975473066391}, {'t', 0.3015094502008}}

var last int64 = 42

func rnd(max float64) float64 {
	last = (last*IA + IC) % IM
	return max * float64(last) / IM
}

// Sink is the output: a buffer that is hashed whenever it fills.
type Sink struct {
	buf   []byte
	hash  uint32
	total uint64
}

func (s *Sink) flush() {
	for _, b := range s.buf {
		s.hash = s.hash*31 + uint32(b)
	}
	s.total += uint64(len(s.buf))
	s.buf = s.buf[:0]
}

func (s *Sink) put(b []byte) {
	if len(s.buf)+len(b) > 65536 {
		s.flush()
	}
	s.buf = append(s.buf, b...)
}

func repeatFasta(out *Sink, header, s string, n int) {
	out.put([]byte(header))
	pos := 0
	line := make([]byte, WIDTH+1)
	for n > 0 {
		m := min(n, WIDTH)
		for i := 0; i < m; i++ {
			line[i] = s[pos]
			pos++
			if pos == len(s) {
				pos = 0
			}
		}
		line[m] = '\n'
		out.put(line[:m+1])
		n -= m
	}
}

func randomFasta(out *Sink, header string, f []Freq, n int) {
	out.put([]byte(header))
	cp := make([]float64, len(f))
	cum := 0.0
	for i, x := range f {
		cum += x.p
		cp[i] = cum
	}
	line := make([]byte, WIDTH+1)
	for n > 0 {
		m := min(n, WIDTH)
		for i := 0; i < m; i++ {
			r := rnd(1.0)
			j := 0
			for j < len(f)-1 && r >= cp[j] {
				j++
			}
			line[i] = f[j].c
		}
		line[m] = '\n'
		out.put(line[:m+1])
		n -= m
	}
}

func main() {
	n := 10000000
	out := &Sink{buf: make([]byte, 0, 65536)}
	repeatFasta(out, ">ONE Homo sapiens alu\n", ALU, 2*n)
	randomFasta(out, ">TWO IUB ambiguity codes\n", IUB, 3*n)
	randomFasta(out, ">THREE Homo sapiens frequency\n", HOMO, 5*n)
	out.flush()
	fmt.Printf("%d bytes, hash %d\n", out.total, out.hash)
}
