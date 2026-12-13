package main

import (
	"bufio"
	"fmt"
	"os"
	"strings"
)

// Rabinowitz-Wagon spigot: n digits of pi with plain int64 arithmetic.
func main() {
	n := int64(10000)
	length := n*10/3 + 1
	a := make([]int64, length)
	for i := range a {
		a[i] = 2
	}
	digits := make([]byte, 0, n+16)
	var nines, predigit int64
	for j := int64(1); j <= n; j++ {
		var q int64
		for i := length; i > 0; i-- {
			x := 10*a[i-1] + q*i
			a[i-1] = x % (2*i - 1)
			q = x / (2*i - 1)
		}
		a[0] = q % 10
		q /= 10
		if q == 9 {
			nines++
		} else if q == 10 {
			digits = append(digits, byte('0'+predigit+1))
			digits = append(digits, strings.Repeat("0", int(nines))...)
			predigit, nines = 0, 0
		} else {
			if j > 1 {
				digits = append(digits, byte('0'+predigit))
			}
			predigit = q
			digits = append(digits, strings.Repeat("9", int(nines))...)
			nines = 0
		}
	}
	digits = append(digits, byte('0'+predigit))
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	for k := 0; k < len(digits); k += 10 {
		m := min(len(digits)-k, 10)
		out.Write(digits[k : k+m])
		out.WriteString(strings.Repeat(" ", 10-m))
		fmt.Fprintf(out, "\t:%d\n", k+m)
	}
}
