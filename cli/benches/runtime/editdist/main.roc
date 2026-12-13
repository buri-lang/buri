# editdist: Levenshtein distance of 10 pairs of random 5,000-7,000 letter DNA
# strings with a two-row dynamic program.

next_rand : I64 -> I64
next_rand = |seed| seed * 48271 % 2147483647

acgt : List(U8)
acgt = Str.to_utf8("acgt")

random_dna : I64 -> (List(U8), I64)
random_dna = |seed0| {
	var $seed = next_rand(seed0)
	len = 5000 + $seed % 2000
	var $s = List.with_capacity(len.to_u64_wrap())
	for _ in 0.I64.until(len) {
		$seed = next_rand($seed)
		$s = $s.append(acgt.get(($seed % 4).to_u64_wrap()) ?? 0)
	}
	($s, $seed)
}

distance : List(U8), List(U8), List(I32), List(I32) -> (I32, List(I32), List(I32))
distance = |a, b, prev0, cur0| {
	n = a.len()
	m = b.len()
	var $prev = prev0
	var $cur = cur0
	for j in 0.U64.until(m + 1) {
		$prev = $prev.set(j, j.to_i32_wrap()) ?? []
	}
	for i in 1.U64.until(n + 1) {
		$cur = $cur.set(0, i.to_i32_wrap()) ?? []
		ai = a.get(i - 1) ?? 0
		for j in 1.U64.until(m + 1) {
			p = $prev.get(j - 1) ?? 0
			var $best = if ai != (b.get(j - 1) ?? 0) p + 1 else p
			up = ($prev.get(j) ?? 0) + 1
			if up < $best {
				$best = up
			}
			left = ($cur.get(j - 1) ?? 0) + 1
			if left < $best {
				$best = left
			}
			$cur = $cur.set(j, $best) ?? []
		}
		t = $prev
		$prev = $cur
		$cur = t
	}
	($prev.get(m) ?? 0, $prev, $cur)
}

main! = |args| {
	var $seed = 42 + (args.len() // 1000).to_i64_wrap()
	var $prev = List.repeat(0.I32, 7001)
	var $cur = List.repeat(0.I32, 7001)
	var $total = 0.I64
	var $out = ""
	for round in 0.I64.until(10) {
		(a, s1) = random_dna($seed)
		(b, s2) = random_dna(s1)
		$seed = s2
		(d, p, c) = distance(a, b, $prev, $cur)
		$prev = p
		$cur = c
		$total = $total + d.to_i64()
		if round < 3 {
			$out = $out.concat("${a.len().to_str()} ${b.len().to_str()} ${d.to_str()}\n")
		}
	}
	echo!("${$out}${$total.to_str()}\n")
	Ok({})
}
