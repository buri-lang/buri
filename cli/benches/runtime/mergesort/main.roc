# mergesort: sort 3M random integers three times with a bottom-up merge sort,
# ping-ponging between the array and one buffer, and check the order.

merge_sort : List(I64), List(I64) -> (List(I64), List(I64))
merge_sort = |a, tmp| {
	n = a.len()
	var $src = a
	var $dst = tmp
	var $width = 1
	while $width < n {
		var $lo = 0
		while $lo < n {
			mid = ($lo + $width).min(n)
			hi = ($lo + 2 * $width).min(n)
			var $i = $lo
			var $j = mid
			var $k = $lo
			while $i < mid and $j < hi {
				si = $src.get($i) ?? 0
				sj = $src.get($j) ?? 0
				if sj < si {
					$dst = $dst.set($k, sj) ?? []
					$j = $j + 1
				} else {
					$dst = $dst.set($k, si) ?? []
					$i = $i + 1
				}
				$k = $k + 1
			}
			while $i < mid {
				$dst = $dst.set($k, $src.get($i) ?? 0) ?? []
				$i = $i + 1
				$k = $k + 1
			}
			while $j < hi {
				$dst = $dst.set($k, $src.get($j) ?? 0) ?? []
				$j = $j + 1
				$k = $k + 1
			}
			$lo = $lo + 2 * $width
		}
		t = $src
		$src = $dst
		$dst = t
		$width = $width * 2
	}
	($src, $dst)
}

main! = |args| {
	n = 3000000 + args.len() // 1000
	var $a = List.repeat(0.I64, n)
	var $tmp = List.repeat(0.I64, n)
	var $seed = 42.I64
	var $check = 0.I64
	for _ in 0.I64.until(3) {
		for i in 0.U64.until(n) {
			$seed = $seed * 48271 % 2147483647
			$a = $a.set(i, $seed % 1000000000) ?? []
		}
		(sorted_list, buffer) = merge_sort($a, $tmp)
		$a = sorted_list
		$tmp = buffer
		var $sorted = 1
		for i in 1.U64.until(n) {
			if ($a.get(i - 1) ?? 0) > ($a.get(i) ?? 0) {
				$sorted = 0
			}
		}
		var $i = 0
		while $i < n {
			$check = ($check * 31 + ($a.get($i) ?? 0)) % 1000000007
			$i = $i + 1000
		}
		$check = ($check + $sorted) % 1000000007
	}
	echo!("${($a.get(0) ?? 0).to_str()} ${($a.get(n // 2) ?? 0).to_str()} ${$check.to_str()}\n")
	Ok({})
}
