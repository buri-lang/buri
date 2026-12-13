package main

import "fmt"

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

func randomDna() []byte {
	s := make([]byte, 5000+nextRand()%2000)
	for i := range s {
		s[i] = "acgt"[nextRand()%4]
	}
	return s
}

// distance is the Levenshtein distance with two rolling rows.
func distance(a, b []byte, prev, cur []int32) int32 {
	m := len(b)
	for j := 0; j <= m; j++ {
		prev[j] = int32(j)
	}
	for i := 1; i <= len(a); i++ {
		cur[0] = int32(i)
		for j := 1; j <= m; j++ {
			best := prev[j-1]
			if a[i-1] != b[j-1] {
				best++
			}
			if prev[j]+1 < best {
				best = prev[j] + 1
			}
			if cur[j-1]+1 < best {
				best = cur[j-1] + 1
			}
			cur[j] = best
		}
		prev, cur = cur, prev
	}
	return prev[m]
}

func main() {
	prev := make([]int32, 7001)
	cur := make([]int32, 7001)
	var total int64
	for round := 0; round < 10; round++ {
		a := randomDna()
		b := randomDna()
		d := distance(a, b, prev, cur)
		total += int64(d)
		if round < 3 {
			fmt.Println(len(a), len(b), d)
		}
	}
	fmt.Println(total)
}
