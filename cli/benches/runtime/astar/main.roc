# astar from Roc's benchmarks: Roc's A* (an open set sorted by cost with Roc's
# quicksort on every step, a cost dict, a came-from dict, and a reconstructed
# path for every cost update), on a generated 200x200 grid with 25% walls.

Candidate : { cost : F64, position : I64 }

n : I64
n = 200

Order(a) : a, a -> [Before, Same, After]

quicksort_help : List(a), Order(a), U64, U64 -> List(a)
quicksort_help = |list, order, low, high|
	if low < high {
		(partition_index, partitioned) = partition(low, high, list, order)
		partitioned
			->quicksort_help(order, low, partition_index.minus_saturated(1))
			->quicksort_help(order, partition_index + 1, high)
	} else {
		list
	}

partition : U64, U64, List(a), Order(a) -> (U64, List(a))
partition = |low, high, initial_list, order|
	match initial_list.get(high) {
		Ok(pivot) => {
			(new_i, new_list) = partition_help(low, low, initial_list, order, high, pivot)
			(new_i, swap(new_i, high, new_list))
		}
		Err(_) => (low, initial_list)
	}

partition_help : U64, U64, List(c), Order(c), U64, c -> (U64, List(c))
partition_help = |i, j, list, order, high, pivot|
	if j < high {
		match list.get(j) {
			Ok(value) =>
				match order(value, pivot) {
					Before | Same => partition_help(i + 1, j + 1, swap(i, j, list), order, high, pivot)
					After => partition_help(i, j + 1, list, order, high, pivot)
				}
			Err(_) => (i, list)
		}
	} else {
		(i, list)
	}

swap : U64, U64, List(a) -> List(a)
swap = |i, j, list|
	match (list.get(i), list.get(j)) {
		(Ok(at_i), Ok(at_j)) => (list.set(i, at_j) ?? []).set(j, at_i) ?? []
		_ => []
	}

by_cost : Candidate, Candidate -> [Before, Same, After]
by_cost = |x, y| if x.cost < y.cost Before else if x.cost > y.cost After else Same

heuristic : I64, I64 -> F64
heuristic = |p, goal| ((p % n - goal % n).abs() + (p // n - goal // n).abs()).to_f64()

is_wall : List(Bool), I64 -> Bool
is_wall = |wall, p| wall.get(p.to_u64_wrap()) ?? True

neighbours : List(Bool), I64 -> List(I64)
neighbours = |wall, p| {
	x = p % n
	y = p // n
	var $out = List.with_capacity(4)
	if y > 0 and !is_wall(wall, p - n) {
		$out = $out.append(p - n)
	}
	if y < n - 1 and !is_wall(wall, p + n) {
		$out = $out.append(p + n)
	}
	if x > 0 and !is_wall(wall, p - 1) {
		$out = $out.append(p - 1)
	}
	if x < n - 1 and !is_wall(wall, p + 1) {
		$out = $out.append(p + 1)
	}
	$out
}

path_length : Dict(I64, I64), I64 -> I64
path_length = |came_from, goal| {
	var $len = 0
	var $at = came_from.get(goal)
	while True {
		match $at {
			Ok(p) => {
				$len = $len + 1
				$at = came_from.get(p)
			}
			Err(_) => break
		}
	}
	$len
}

main! = |args| {
	zero = (args.len() // 1000).to_i64_wrap()
	var $seed = 42 + zero
	var $wall_list = List.with_capacity((n * n).to_u64_wrap())
	for _ in 0.I64.until(n * n) {
		$seed = $seed * 48271 % 2147483647
		$wall_list = $wall_list.append($seed % 100 < 25)
	}
	start = 0.I64
	goal = n * n - 1
	var $wall = $wall_list
	for p in [start, start + 1, start + n, goal, goal - 1, goal - n] {
		$wall = $wall.set(p.to_u64_wrap(), False) ?? []
	}
	wall = $wall

	$costs : Dict(I64, F64)
	var $costs = Dict.single(start, 0)
	$came_from : Dict(I64, I64)
	var $came_from = Dict.empty()
	$evaluated : Set(I64)
	var $evaluated = Set.empty()
	var $open = [start]
	var $steps = 0.I64
	var $found = -1.I64
	while !$open.is_empty() {
		$candidates : List(Candidate)
		var $candidates = List.with_capacity($open.len())
		for p in $open {
			match $costs.get(p) {
				Ok(c) => {
					$candidates = $candidates.append({ cost: c + heuristic(p, goal), position: p })
				}
				Err(_) => {}
			}
		}
		if $candidates.is_empty() {
			break
		}
		sorted = quicksort_help($candidates, by_cost, 0, $candidates.len() - 1)
		current = (sorted.first() ?? { cost: 0, position: 0 }).position
		$steps = $steps + 1
		if current == goal {
			$found = path_length($came_from, goal)
			break
		}
		at = $open.find_first_index(|q| q == current) ?? 0
		$open = $open.drop_swap(at)
		$evaluated = $evaluated.insert(current)
		for nb in neighbours(wall, current) {
			if !$evaluated.contains(nb) {
				if !$open.contains(nb) {
					$open = $open.append(nb)
				}
				old_from = $came_from.get(nb)
				$came_from = $came_from.insert(nb, current)
				distance = path_length($came_from, nb).to_f64()
				match $costs.get(nb) {
					Ok(prev) if !(distance < prev) =>
						match old_from {
							Ok(f) => {
								$came_from = $came_from.insert(nb, f)
							}
							Err(_) => {}
						}
					_ => {
						$costs = $costs.insert(nb, distance)
					}
				}
			}
		}
	}
	echo!("steps: ${$steps.to_str()}\npath length: ${$found.to_str()}\n")
	Ok({})
}
