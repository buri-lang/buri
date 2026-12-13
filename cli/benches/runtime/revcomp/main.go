package main

import (
	"bufio"
	"fmt"
	"os"
)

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

func repeatFasta(out []byte, header, s string, n int) []byte {
	out = append(out, header...)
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
		out = append(out, line[:m+1]...)
		n -= m
	}
	return out
}

func randomFasta(out []byte, header string, f []Freq, n int) []byte {
	out = append(out, header...)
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
		out = append(out, line[:m+1]...)
		n -= m
	}
	return out
}

// revcomp reverse-complements every sequence of a fasta text, re-wrapped at 60.
func revcomp(in []byte, comp *[256]byte) []byte {
	var out, seq []byte
	i := 0
	for i < len(in) {
		h := i
		for in[i] != '\n' {
			i++
		}
		i++
		out = append(out, in[h:i]...)
		start := i
		for i < len(in) && in[i] != '>' {
			i++
		}
		seq = seq[:0]
		for j := i - 1; j >= start; j-- {
			if c := in[j]; c != '\n' {
				seq = append(seq, comp[c])
			}
		}
		for k := 0; k < len(seq); k += WIDTH {
			out = append(out, seq[k:min(k+WIDTH, len(seq))]...)
			out = append(out, '\n')
		}
	}
	return out
}

func hash(b []byte) uint32 {
	var h uint32
	for _, c := range b {
		h = h*31 + uint32(c)
	}
	return h
}

func main() {
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	var comp [256]byte
	for i := range comp {
		comp[i] = byte(i)
	}
	from, to := "ACGTUMRWSYKVHDBN", "TGCAAKYWSRMBDHVN"
	for i := 0; i < len(from); i++ {
		comp[from[i]] = to[i]
		comp[from[i]-'A'+'a'] = to[i]
	}
	n := 5000000
	var text []byte
	text = repeatFasta(text, ">ONE Homo sapiens alu\n", ALU, 2*n)
	text = randomFasta(text, ">TWO IUB ambiguity codes\n", IUB, 3*n)
	text = randomFasta(text, ">THREE Homo sapiens frequency\n", HOMO, 5*n)
	fmt.Fprintf(out, "input %d bytes, hash %d\n", len(text), hash(text))
	for pass := 1; pass <= 4; pass++ {
		text = revcomp(text, &comp)
		fmt.Fprintf(out, "pass %d: %d bytes, hash %d\n", pass, len(text), hash(text))
	}
}
