// nqueens from Roc's benchmarks (Koka's nqueens): build every solution as a
// cons list of queen positions, sharing tails between solutions.
package main

import "fmt"

type Row struct {
	q    int64
	next *Row
}

type Sol struct {
	row  *Row
	next *Sol
}

func safe(queen, diagonal int64, xs *Row) bool {
	for ; xs != nil; xs, diagonal = xs.next, diagonal+1 {
		q := xs.q
		if !(queen != q && queen != q+diagonal && queen != q-diagonal) {
			return false
		}
	}
	return true
}

func appendSafe(k int64, soln *Row, solns *Sol) *Sol {
	for ; k > 0; k-- {
		if safe(k, 1, soln) {
			solns = &Sol{&Row{k, soln}, solns}
		}
	}
	return solns
}

func extend(n int64, acc, solutions *Sol) *Sol {
	for ; solutions != nil; solutions = solutions.next {
		acc = appendSafe(n, solutions.row, acc)
	}
	return acc
}

func findSolutions(n, k int64) *Sol {
	if k <= 0 {
		return &Sol{nil, nil}
	}
	return extend(n, nil, findSolutions(n, k-1))
}

func main() {
	const n = 13
	var length int64
	for s := findSolutions(n, n); s != nil; s = s.next {
		length++
	}
	fmt.Println(length)
}
