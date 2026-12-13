package main

import (
	"bufio"
	"fmt"
	"os"
	"sort"
	"strconv"
)

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

const rows = 1500000

var categories = []string{"books", "games", "garden", "kitchen", "music", "office", "sports", "toys"}

func word(b []byte) []byte {
	n := 3 + nextRand()%6
	for i := int64(0); i < n; i++ {
		b = append(b, byte('a'+nextRand()%26))
	}
	return b
}

func digits(b []byte) int64 {
	var v int64
	for _, c := range b {
		if c != '.' {
			v = v*10 + int64(c-'0')
		}
	}
	return v
}

func main() {
	t := []byte("id,name,amount,price,category,comment\n")
	for r := int64(0); r < rows; r++ {
		t = strconv.AppendInt(t, r, 10)
		t = append(t, ',')
		if nextRand()%5 == 0 {
			t = append(t, '"')
			t = word(t)
			t = append(t, ", "...)
			t = word(t)
			t = append(t, '"')
		} else {
			t = word(t)
		}
		amount := nextRand()%200001 - 100000
		price := nextRand() % 100000
		t = fmt.Appendf(t, ",%d,%d.%02d,", amount, price/100, price%100)
		t = append(t, categories[nextRand()%8]...)
		t = append(t, ',')
		if nextRand()%4 == 0 {
			t = append(t, "\"say \"\""...)
			t = word(t)
			t = append(t, "\"\" ok\""...)
		} else {
			t = word(t)
		}
		t = append(t, '\n')
	}

	// Parse one row at a time into a byte buffer plus field end offsets.
	var row []byte
	var ends []int
	var nrows, amountSum, centsSum, quoted, textBytes int64
	cats := make(map[string]*int64)
	header := true
	for i := 0; i < len(t); {
		row = row[:0]
		ends = ends[:0]
		for {
			if t[i] == '"' {
				quoted++
				i++
				for {
					if t[i] == '"' {
						if t[i+1] == '"' {
							row = append(row, '"')
							i += 2
						} else {
							i++
							break
						}
					} else {
						row = append(row, t[i])
						i++
					}
				}
			} else {
				s := i
				for t[i] != ',' && t[i] != '\n' {
					i++
				}
				row = append(row, t[s:i]...)
			}
			ends = append(ends, len(row))
			i++
			if t[i-1] == '\n' {
				break
			}
		}
		if header {
			header = false
			continue
		}
		nrows++
		amount := row[ends[1]:ends[2]]
		if len(amount) > 0 && amount[0] == '-' {
			amountSum -= digits(amount[1:])
		} else {
			amountSum += digits(amount)
		}
		centsSum += digits(row[ends[2]:ends[3]])
		cat := row[ends[3]:ends[4]]
		if p := cats[string(cat)]; p != nil {
			*p++
		} else {
			one := int64(1)
			cats[string(cat)] = &one
		}
		textBytes += int64(ends[1] - ends[0] + ends[5] - ends[4])
	}
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	fmt.Fprintf(out, "rows %d amount %d cents %d quoted %d text %d\n", nrows, amountSum, centsSum, quoted, textBytes)
	keys := make([]string, 0, len(cats))
	for k := range cats {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	for _, k := range keys {
		fmt.Fprintf(out, "%s %d\n", k, *cats[k])
	}
}
