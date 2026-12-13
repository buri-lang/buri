package main

import (
	"fmt"
	"strconv"
)

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

const objects = 200000
const rounds = 5

func genString(b []byte) []byte {
	b = append(b, '"')
	n := 2 + nextRand()%10
	for i := int64(0); i < n; i++ {
		switch r := nextRand() % 40; {
		case r == 0:
			b = append(b, `\"`...)
		case r == 1:
			b = append(b, `\\`...)
		case r == 2:
			b = append(b, `\n`...)
		case r == 3:
			b = append(b, `\t`...)
		case r < 8:
			b = append(b, ' ')
		default:
			b = append(b, byte('a'+nextRand()%26))
		}
	}
	return append(b, '"')
}

func genObject(b []byte, id int64) []byte {
	b = append(b, `{"id":`...)
	b = strconv.AppendInt(b, id, 10)
	b = append(b, `,"name":`...)
	b = genString(b)
	b = append(b, `,"tags":[`...)
	k := nextRand() % 4
	for i := int64(0); i < k; i++ {
		if i > 0 {
			b = append(b, ',')
		}
		b = genString(b)
	}
	b = append(b, `],"score":`...)
	b = strconv.AppendInt(b, nextRand()%2000001-1000000, 10)
	if nextRand()%2 != 0 {
		b = append(b, `,"active":true`...)
	} else {
		b = append(b, `,"active":false`...)
	}
	b = append(b, `,"meta":`...)
	if nextRand()%3 == 0 {
		b = append(b, "null"...)
	} else {
		b = append(b, `{"x":`...)
		b = strconv.AppendInt(b, nextRand()%1000, 10)
		b = append(b, `,"y":[`...)
		m := 1 + nextRand()%5
		for i := int64(0); i < m; i++ {
			if i > 0 {
				b = append(b, ',')
			}
			b = strconv.AppendInt(b, nextRand()%100000-50000, 10)
		}
		b = append(b, "]}"...)
	}
	return append(b, '}')
}

const (
	jNull = iota
	jBool
	jInt
	jStr
	jArr
	jObj
)

type member struct {
	key   string
	value value
}

type value struct {
	kind    int
	i       int64
	s       string
	items   []value
	members []member
}

type parser struct {
	s   []byte
	p   int
	buf []byte
}

func (ps *parser) skipWS() {
	for ps.p < len(ps.s) && (ps.s[ps.p] == ' ' || ps.s[ps.p] == '\n' || ps.s[ps.p] == '\t' || ps.s[ps.p] == '\r') {
		ps.p++
	}
}

func (ps *parser) str() string {
	ps.p++
	ps.buf = ps.buf[:0]
	for {
		c := ps.s[ps.p]
		ps.p++
		if c == '"' {
			break
		}
		if c == '\\' {
			e := ps.s[ps.p]
			ps.p++
			switch e {
			case 'n':
				c = '\n'
			case 't':
				c = '\t'
			default:
				c = e
			}
		}
		ps.buf = append(ps.buf, c)
	}
	return string(ps.buf)
}

func (ps *parser) value() value {
	ps.skipWS()
	switch c := ps.s[ps.p]; c {
	case '{':
		ps.p++
		v := value{kind: jObj}
		ps.skipWS()
		if ps.s[ps.p] == '}' {
			ps.p++
			return v
		}
		for {
			ps.skipWS()
			k := ps.str()
			ps.skipWS()
			ps.p++
			v.members = append(v.members, member{k, ps.value()})
			ps.skipWS()
			ps.p++
			if ps.s[ps.p-1] == '}' {
				return v
			}
		}
	case '[':
		ps.p++
		v := value{kind: jArr}
		ps.skipWS()
		if ps.s[ps.p] == ']' {
			ps.p++
			return v
		}
		for {
			v.items = append(v.items, ps.value())
			ps.skipWS()
			ps.p++
			if ps.s[ps.p-1] == ']' {
				return v
			}
		}
	case '"':
		return value{kind: jStr, s: ps.str()}
	case 't':
		ps.p += 4
		return value{kind: jBool, i: 1}
	case 'f':
		ps.p += 5
		return value{kind: jBool}
	case 'n':
		ps.p += 4
		return value{kind: jNull}
	default:
		neg := c == '-'
		if neg {
			ps.p++
		}
		var x int64
		for ps.p < len(ps.s) && ps.s[ps.p] >= '0' && ps.s[ps.p] <= '9' {
			x = x*10 + int64(ps.s[ps.p]-'0')
			ps.p++
		}
		if neg {
			x = -x
		}
		return value{kind: jInt, i: x}
	}
}

type stats struct{ values, ints, stringBytes int64 }

func writeString(b []byte, s string) []byte {
	b = append(b, '"')
	for i := 0; i < len(s); i++ {
		switch c := s[i]; c {
		case '"':
			b = append(b, `\"`...)
		case '\\':
			b = append(b, `\\`...)
		case '\n':
			b = append(b, `\n`...)
		case '\t':
			b = append(b, `\t`...)
		default:
			b = append(b, c)
		}
	}
	return append(b, '"')
}

func serialize(b []byte, v *value, st *stats) []byte {
	st.values++
	switch v.kind {
	case jNull:
		b = append(b, "null"...)
	case jBool:
		if v.i != 0 {
			b = append(b, "true"...)
		} else {
			b = append(b, "false"...)
		}
	case jInt:
		st.ints += v.i
		b = strconv.AppendInt(b, v.i, 10)
	case jStr:
		st.stringBytes += int64(len(v.s))
		b = writeString(b, v.s)
	case jArr:
		b = append(b, '[')
		for i := range v.items {
			if i > 0 {
				b = append(b, ',')
			}
			b = serialize(b, &v.items[i], st)
		}
		b = append(b, ']')
	case jObj:
		b = append(b, '{')
		for i := range v.members {
			if i > 0 {
				b = append(b, ',')
			}
			st.stringBytes += int64(len(v.members[i].key))
			b = writeString(b, v.members[i].key)
			b = append(b, ':')
			b = serialize(b, &v.members[i].value, st)
		}
		b = append(b, '}')
	}
	return b
}

func main() {
	doc := []byte{'['}
	for i := int64(0); i < objects; i++ {
		if i > 0 {
			doc = append(doc, ',')
		}
		doc = genObject(doc, i)
	}
	doc = append(doc, ']')

	var st stats
	ok := true
	outlen := 0
	for r := 0; r < rounds; r++ {
		ps := &parser{s: doc}
		root := ps.value()
		out := serialize(nil, &root, &st)
		ok = ok && string(out) == string(doc)
		outlen = len(out)
	}
	result := "ok"
	if !ok {
		result = "MISMATCH"
	}
	fmt.Printf("bytes %d values %d ints %d string_bytes %d roundtrip %s\n", outlen, st.values, st.ints, st.stringBytes, result)
}
