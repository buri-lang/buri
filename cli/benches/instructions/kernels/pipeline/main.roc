# pipeline: a map-filter-sum loop over 20,000 integers, 500 times.

main! = |args| {
	zero = (args.len() // 1000).to_i64_wrap()
	var $acc = 0.I64
	var $k = 500 + zero
	while $k > 0 {
		k = $k
		s = 0.I64.until(20000)
			.map(|x| x * 3 + k)
			.keep_if(|y| y % 2 == 0)
			.map(|y| y // 2 + 1)
			.sum()
		$acc = ($acc + s) % 1000000007
		$k = $k - 1
	}
	echo!("${$acc.to_str()}\n")
	Ok({})
}
