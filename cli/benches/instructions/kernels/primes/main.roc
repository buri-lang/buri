# primes: count primes below 2,000,000 by trial division over odd divisors.

is_prime : I64 -> Bool
is_prime = |n| {
	var $d = 3
	while $d * $d <= n {
		if n % $d == 0 {
			return False
		}
		$d = $d + 2
	}
	True
}

main! = |args| {
	zero = (args.len() // 1000).to_i64_wrap()
	var $found = 1.I64
	var $n = 3 + zero
	while $n < 2000000 {
		if is_prime($n) {
			$found = $found + 1
		}
		$n = $n + 2
	}
	echo!("${$found.to_str()}\n")
	Ok({})
}
