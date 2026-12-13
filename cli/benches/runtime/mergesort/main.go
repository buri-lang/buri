package main

import "fmt"

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

// mergeSort is a bottom-up merge sort, ping-ponging between a and one buffer.
func mergeSort(a, tmp []int64) {
	n := len(a)
	src, dst := a, tmp
	for width := 1; width < n; width *= 2 {
		for lo := 0; lo < n; lo += 2 * width {
			mid := min(lo+width, n)
			hi := min(lo+2*width, n)
			i, j, k := lo, mid, lo
			for i < mid && j < hi {
				if src[j] < src[i] {
					dst[k] = src[j]
					j++
				} else {
					dst[k] = src[i]
					i++
				}
				k++
			}
			k += copy(dst[k:], src[i:mid])
			copy(dst[k:], src[j:hi])
		}
		src, dst = dst, src
	}
	if &src[0] != &a[0] {
		copy(a, src)
	}
}

func main() {
	n := 3000000
	a := make([]int64, n)
	tmp := make([]int64, n)
	var check int64
	for round := 0; round < 3; round++ {
		for i := range a {
			a[i] = nextRand() % 1000000000
		}
		mergeSort(a, tmp)
		var sorted int64 = 1
		for i := 1; i < n; i++ {
			if a[i-1] > a[i] {
				sorted = 0
			}
		}
		for i := 0; i < n; i += 1000 {
			check = (check*31 + a[i]) % 1000000007
		}
		check = (check + sorted) % 1000000007
	}
	fmt.Println(a[0], a[n/2], check)
}
