# fannkuch-redux for n = 11: walk every permutation, counting pancake flips.

at : List(I64), I64 -> I64
at = |l, i| l.get(i.to_u64_wrap()) ?? 0

put : List(I64), I64, I64 -> List(I64)
put = |l, i, v| l.set(i.to_u64_wrap(), v) ?? []

flip_count : List(I64), List(I64), I64 -> (I64, List(I64))
flip_count = |perm1, buf, n| {
	var $perm = buf
	for i in 0.I64.until(n) {
		$perm = put($perm, i, at(perm1, i))
	}
	var $flips = 0
	var $k = at($perm, 0)
	while $k != 0 {
		var $i = 0
		var $j = $k
		while $i < $j {
			t = at($perm, $i)
			$perm = put($perm, $i, at($perm, $j))
			$perm = put($perm, $j, t)
			$i = $i + 1
			$j = $j - 1
		}
		$flips = $flips + 1
		$k = at($perm, 0)
	}
	($flips, $perm)
}

main! = |args| {
	n = 11 + (args.len() // 1000).to_i64_wrap()
	var $perm1 = List.with_capacity(16)
	for i in 0.I64.until(16) {
		$perm1 = $perm1.append(i)
	}
	var $count = List.repeat(0.I64, 16)
	var $perm = List.repeat(0.I64, 16)
	var $maxflips = 0
	var $checksum = 0
	var $permcount = 0
	var $r = n
	while True {
		while $r != 1 {
			$count = put($count, $r - 1, $r)
			$r = $r - 1
		}
		(flips, buf) = flip_count($perm1, $perm, n)
		$perm = buf
		if flips > $maxflips {
			$maxflips = flips
		}
		$checksum = $checksum + (if $permcount % 2 == 0 flips else -flips)
		while True {
			if $r == n {
				echo!("${$checksum.to_str()}\nPfannkuchen(${n.to_str()}) = ${$maxflips.to_str()}\n")
				return Ok({})
			}
			p0 = at($perm1, 0)
			for i in 0.I64.until($r) {
				$perm1 = put($perm1, i, at($perm1, i + 1))
			}
			$perm1 = put($perm1, $r, p0)
			$count = put($count, $r, at($count, $r) - 1)
			if at($count, $r) > 0 {
				break
			}
			$r = $r + 1
		}
		$permcount = $permcount + 1
	}
}
