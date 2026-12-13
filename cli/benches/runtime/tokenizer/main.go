package main

import (
	"bufio"
	"fmt"
	"os"
	"strconv"
)

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

const tokens = 10000000

var keywords = []string{"if", "else", "while", "for", "return", "let", "fn"}
var ops = []string{"==", "!=", "<=", ">=", "&&", "||", "->", "+=", "-=", "+", "-", "*", "/", "%",
	"=", "<", ">", "!", "&", "|", "(", ")", "{", "}", "[", "]", ";", ",", "."}

const (
	kIdent = iota
	kKeyword
	kInt
	kString
	kComment
	kOp
)

var kindNames = []string{"ident", "keyword", "int", "string", "comment", "op"}

type token struct {
	kind       int
	start, len uint32
}

func word(b []byte) []byte {
	n := 1 + nextRand()%8
	for i := int64(0); i < n; i++ {
		b = append(b, byte('a'+nextRand()%26))
	}
	return b
}

func isAlpha(c byte) bool { return c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' || c == '_' }
func isDigit(c byte) bool { return c >= '0' && c <= '9' }

func tokenize(s []byte) []token {
	n := len(s)
	var toks []token
	for i := 0; i < n; {
		c := s[i]
		if c == ' ' || c == '\n' || c == '\t' {
			i++
			continue
		}
		start := i
		var kind int
		switch {
		case isAlpha(c):
			for i < n && (isAlpha(s[i]) || isDigit(s[i])) {
				i++
			}
			kind = kIdent
			for _, k := range keywords {
				if k == string(s[start:i]) {
					kind = kKeyword
				}
			}
		case isDigit(c):
			for i < n && isDigit(s[i]) {
				i++
			}
			kind = kInt
		case c == '"':
			i++
			for s[i] != '"' {
				if s[i] == '\\' {
					i += 2
				} else {
					i++
				}
			}
			i++
			kind = kString
		case c == '/' && i+1 < n && s[i+1] == '/':
			for i < n && s[i] != '\n' {
				i++
			}
			kind = kComment
		default:
			kind = kOp
			i++
			if i < n {
				d := s[i]
				if d == '=' && (c == '=' || c == '!' || c == '<' || c == '>' || c == '+' || c == '-') ||
					c == '&' && d == '&' || c == '|' && d == '|' || c == '-' && d == '>' {
					i++
				}
			}
		}
		toks = append(toks, token{kind, uint32(start), uint32(i - start)})
	}
	return toks
}

func main() {
	var src []byte
	for t := 0; t < tokens; t++ {
		r := nextRand() % 100
		switch {
		case r < 30:
			n := 1 + nextRand()%10
			src = append(src, byte('a'+nextRand()%26))
			for i := int64(1); i < n; i++ {
				c := nextRand() % 38
				switch {
				case c < 26:
					src = append(src, byte('a'+c))
				case c < 36:
					src = append(src, byte('0'+c-26))
				default:
					src = append(src, '_')
				}
			}
		case r < 40:
			src = append(src, keywords[nextRand()%7]...)
		case r < 55:
			src = strconv.AppendInt(src, nextRand()%100000, 10)
		case r < 60:
			src = append(src, '"')
			src = word(src)
			if nextRand()%4 == 0 {
				src = append(src, '\\', '"')
			}
			src = append(src, ' ')
			src = word(src)
			src = append(src, '"')
		case r < 62:
			src = append(src, "// "...)
			src = word(src)
			src = append(src, ' ')
			src = word(src)
			src = append(src, '\n')
		default:
			src = append(src, ops[nextRand()%29]...)
		}
		if nextRand()%10 == 0 {
			src = append(src, '\n')
		} else {
			src = append(src, ' ')
		}
	}

	toks := tokenize(src)
	var counts [6]int64
	var intSum, identBytes, twoCharOps int64
	for _, t := range toks {
		counts[t.kind]++
		switch {
		case t.kind == kInt:
			var v int64
			for _, d := range src[t.start : t.start+t.len] {
				v = v*10 + int64(d-'0')
			}
			intSum += v
		case t.kind == kIdent:
			identBytes += int64(t.len)
		case t.kind == kOp && t.len == 2:
			twoCharOps++
		}
	}
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	fmt.Fprintf(out, "bytes %d tokens %d\n", len(src), len(toks))
	for k, name := range kindNames {
		fmt.Fprintf(out, "%s %d\n", name, counts[k])
	}
	fmt.Fprintf(out, "int_sum %d ident_bytes %d two_char_ops %d\n", intSum, identBytes, twoCharOps)
}
