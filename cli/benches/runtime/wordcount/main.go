package main

import (
	"bufio"
	"fmt"
	"os"
	"sort"
	"strings"
)

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

const vocabSize = 5000
const words = 8000000

func main() {
	vocab := make([]string, vocabSize)
	for i := range vocab {
		n := 2 + nextRand()%9
		b := make([]byte, n)
		for j := range b {
			b[j] = byte('a' + nextRand()%26)
		}
		vocab[i] = string(b)
	}
	var sb strings.Builder
	sb.Grow(words * 12)
	for w := 0; w < words; w++ {
		idx := nextRand() % (nextRand()%vocabSize + 1)
		sb.WriteString(vocab[idx])
		if nextRand()%12 == 0 {
			sb.WriteByte('\n')
		} else {
			sb.WriteByte(' ')
		}
	}
	text := sb.String()

	counts := make(map[string]int64)
	var total int64
	i := 0
	for i < len(text) {
		for i < len(text) && (text[i] == ' ' || text[i] == '\n') {
			i++
		}
		start := i
		for i < len(text) && text[i] != ' ' && text[i] != '\n' {
			i++
		}
		if i > start {
			counts[text[start:i]]++
			total++
		}
	}

	type entry struct {
		word  string
		count int64
	}
	all := make([]entry, 0, len(counts))
	for w, c := range counts {
		all = append(all, entry{w, c})
	}
	sort.Slice(all, func(a, b int) bool {
		if all[a].count != all[b].count {
			return all[a].count > all[b].count
		}
		return all[a].word < all[b].word
	})
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	fmt.Fprintf(out, "%d words, %d distinct\n", total, len(all))
	for _, e := range all[:10] {
		fmt.Fprintf(out, "%s %d\n", e.word, e.count)
	}
}
