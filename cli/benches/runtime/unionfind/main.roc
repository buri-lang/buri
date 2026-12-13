# unionfind: 4M random unions and 8M connectivity queries over 4M elements with
# union by size and path halving.

geti : List(I32), I32 -> I32
geti = |l, i| l.get(i.to_u64_wrap()) ?? 0

find : List(I32), I32 -> (List(I32), I32)
find = |parent0, x0| {
	var $parent = parent0
	var $x = x0
	while geti($parent, $x) != $x {
		gp = geti($parent, geti($parent, $x))
		$parent = $parent.set($x.to_u64_wrap(), gp) ?? []
		$x = gp
	}
	($parent, $x)
}

main! = |args| {
	n = 4000000.I64 + (args.len() // 1000).to_i64_wrap()
	var $parent = List.with_capacity(n.to_u64_wrap())
	for i in 0.I64.until(n) {
		$parent = $parent.append(i.to_i32_wrap())
	}
	var $size = List.repeat(1.I32, n.to_u64_wrap())
	var $seed = 42.I64
	var $components = n
	var $same = 0.I64
	var $check = 0.I64
	for _ in 0.I64.until(4) {
		for _ in 0.I64.until(1000000) {
			$seed = $seed * 48271 % 2147483647
			a0 = ($seed % n).to_i32_wrap()
			$seed = $seed * 48271 % 2147483647
			b0 = ($seed % n).to_i32_wrap()
			(p1, ra) = find($parent, a0)
			(p2, rb) = find(p1, b0)
			$parent = p2
			if ra != rb {
				(a, b) = if geti($size, ra) < geti($size, rb) (rb, ra) else (ra, rb)
				$parent = $parent.set(b.to_u64_wrap(), a) ?? []
				$size = $size.set(a.to_u64_wrap(), geti($size, a) + geti($size, b)) ?? []
				$components = $components - 1
			}
		}
		for _ in 0.I64.until(2000000) {
			$seed = $seed * 48271 % 2147483647
			a0 = ($seed % n).to_i32_wrap()
			$seed = $seed * 48271 % 2147483647
			b0 = ($seed % n).to_i32_wrap()
			(p1, ra) = find($parent, a0)
			(p2, rb) = find(p1, b0)
			$parent = p2
			if ra == rb {
				$same = $same + 1
			}
		}
		$check = ($check * 31 + $components) % 1000000007
	}
	var $largest = 0.I64
	for i in 0.I64.until(n) {
		if geti($parent, i.to_i32_wrap()) == i.to_i32_wrap() {
			s = geti($size, i.to_i32_wrap()).to_i64()
			if s > $largest {
				$largest = s
			}
		}
	}
	echo!("${$components.to_str()} ${$same.to_str()} ${$largest.to_str()} ${$check.to_str()}\n")
	Ok({})
}
