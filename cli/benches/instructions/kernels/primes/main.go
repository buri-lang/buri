package main

import "fmt"

func isPrime(n int64) bool {
	for d := int64(3); d*d <= n; d += 2 {
		if n%d == 0 {
			return false
		}
	}
	return true
}

func main() {
	found := int64(1)
	for n := int64(3); n < 2000000; n += 2 {
		if isPrime(n) {
			found++
		}
	}
	fmt.Println(found)
}
