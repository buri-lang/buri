# base64 from Roc's benchmarks: Roc's encoder (three bytes to a 24-bit word to
# four characters, padding with '=') and decoder, run on "Hello World", then on
# a 1,000,000-byte generated buffer 200 times; the checksum covers the last
# round's encoded text.

alphabet : List(U8)
alphabet = Str.to_utf8("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/")

equals : U8
equals = 61

bits_to_chars : List(U8), U32, U64 -> List(U8)
bits_to_chars = |out, bits, missing| {
	p = alphabet.get(bits.shr_zf_wrap(18).to_u64()) ?? 0
	q = alphabet.get(bits.shr_zf_wrap(12).bitwise_and(63).to_u64()) ?? 0
	r = if missing >= 2 equals else alphabet.get(bits.shr_zf_wrap(6).bitwise_and(63).to_u64()) ?? 0
	s = if missing >= 1 equals else alphabet.get(bits.bitwise_and(63).to_u64()) ?? 0
	out.append(p).append(q).append(r).append(s)
}

byte : List(U8), U64 -> U32
byte = |bytes, i| (bytes.get(i) ?? 0).to_u32()

encode : List(U8), U64 -> List(U8)
encode = |bytes, len| {
	var $out = []
	var $i = 0
	while len - $i >= 3 {
		bits = byte(bytes, $i).shl_wrap(16).bitwise_or(byte(bytes, $i + 1).shl_wrap(8)).bitwise_or(byte(bytes, $i + 2))
		$out = bits_to_chars($out, bits, 0)
		$i = $i + 3
	}
	if len - $i == 2 {
		bits_to_chars($out, byte(bytes, $i).shl_wrap(16).bitwise_or(byte(bytes, $i + 1).shl_wrap(8)), 1)
	} else if len - $i == 1 {
		bits_to_chars($out, byte(bytes, $i).shl_wrap(16), 2)
	} else {
		$out
	}
}

char_bits : U8 -> U32
char_bits = |c|
	if c >= 'A' and c <= 'Z'
		(c - 'A').to_u32()
	else if c >= 'a' and c <= 'z'
		(c - 'a').to_u32() + 26
	else if c >= '0' and c <= '9'
		(c - '0').to_u32() + 52
	else if c == '+'
		62
	else if c == '/'
		63
	else
		0

decode : List(U8) -> List(U8)
decode = |s| {
	len = s.len()
	var $out = []
	var $i = 0
	while $i + 4 <= len {
		c2 = s.get($i + 2) ?? 0
		c3 = s.get($i + 3) ?? 0
		bits = char_bits(s.get($i) ?? 0).shl_wrap(18)
			.bitwise_or(char_bits(s.get($i + 1) ?? 0).shl_wrap(12))
			.bitwise_or(char_bits(c2).shl_wrap(6))
			.bitwise_or(char_bits(c3))
		$out = $out.append(bits.shr_zf_wrap(16).to_u8_wrap())
		if c2 != equals {
			$out = $out.append(bits.shr_zf_wrap(8).to_u8_wrap())
		}
		if c3 != equals {
			$out = $out.append(bits.to_u8_wrap())
		}
		$i = $i + 4
	}
	$out
}

main! = |args| {
	zero = args.len() // 1000
	hello = Str.to_utf8("Hello World")
	e = encode(hello, hello.len())
	d = decode(e)
	echo!("encoded: ${Str.from_utf8_lossy(e)}\ndecoded: ${Str.from_utf8_lossy(d)}\n")

	n = 1000000 + zero
	var $input = List.with_capacity(n)
	var $seed = 42.I64
	for _ in 0.U64.until(n) {
		$seed = $seed * 48271 % 2147483647
		$input = $input.append($seed.bitwise_and(255).to_u8_wrap())
	}
	input = $input
	var $a = 1.U32
	var $b = 0.U32
	var $encoded_len = 0.U64
	var $same = True
	for round in 0.U64.until(200) {
		len = n - round
		enc = encode(input, len)
		dec = decode(enc)
		$same = $same and dec == input.take_first(len)
		$encoded_len = $encoded_len + enc.len()
		if round == 199 {
			for c in enc {
				$a = ($a + c.to_u32()) % 65521
				$b = ($b + $a) % 65521
			}
		}
	}
	ok = if $same "ok" else "FAILED"
	echo!("encoded bytes: ${$encoded_len.to_str()}\nchecksum: ${$b.shl_wrap(16).bitwise_or($a).to_str()}\nround trip: ${ok}\n")
	Ok({})
}
