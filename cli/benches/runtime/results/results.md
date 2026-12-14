# Runtime benchmark results, 2026-12-13

Measured on an Apple M3 Pro (12 cores, 36 GB, macOS 26.6.2). Each figure is the best of 5 runs, and peak memory is the median peak memory footprint. The last table shows the 1-minute load during each program's runs; where it was high, instructions retired compare better than wall time.

Toolchains:

- C: Apple clang version 21.0.0 (clang-2100.3.34.2); -O2 and -O3, -std=c17
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25); -C opt-level=3 -C lto=fat -C codegen-units=1 -C strip=debuginfo
- Zig: zig 0.17.1; -O ReleaseFast
- Go: go version go1.27.4 darwin/arm64; default go build
- Roc: Roc compiler version nightly-2026-12-08-e7b92d0; roc build --opt=speed, echo platform
- Buri: buri from land/runtime-gap-5, nested variants and matched pairs taken apart, on top of land/runtime-gap-4 (cargo build --release --features backend-llvm), for both columns, measured 2026-12-13 at a 1-minute load of 10–50. Compare its columns by instructions retired. The other languages are from 2026-12-10; buri build --release (LLVM) for Buri, the default dev build for Buri dev

## Geometric means relative to C -O3

Lower is better, and 1.00 equals C -O3. Each mean covers only the programs that language has, so a language with fewer programs is compared on that subset.

| Language | Programs | Wall | CPU | Instructions | Cycles | Peak memory | Binary size | Compile time | Fastest in |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| C -O2 | 49 | 1.04 | 1.03 | 1.04 | 1.03 | 1.00 | 1.00 | 1.25 | 12 |
| C -O3 | 49 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 14 |
| Rust | 49 | 1.17 | 1.16 | 1.30 | 1.19 | 0.95 | 9.17 | 25.92 | 9 |
| Zig | 49 | 1.13 | 1.15 | 1.18 | 1.14 | 1.00 | 9.61 | 70.24 | 10 |
| Go | 49 | 1.45 | 1.75 | 2.12 | 1.77 | 1.84 | 58.07 | 4.72 | 2 |
| Roc | 20 | 3.15 | 3.61 | 4.44 | 3.36 | 1.32 | 1.94 | 4.72 | 0 |
| Buri | 49 | 2.31 | 2.09 | 2.61 | 1.88 | 1.75 | 13.87 | 1.40 | 2 |
| Buri dev | 49 | 6.72 | 6.70 | 7.18 | 5.54 | 1.81 | 12.77 | 0.18 | 0 |

## Wall time, best of 5

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev | Fastest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| astar (Roc) | 776 ms | 774 ms | 951 ms | 1817 ms | 1451 ms | 6698 ms | 2289 ms | 18.1 s | C -O3 |
| base64 (Roc) | 738 ms | 308 ms | 855 ms | 1431 ms | 1207 ms | 1019 ms | 2327 ms | 8452 ms | C -O3 |
| bfs_grid | 512 ms | 512 ms | 612 ms | 487 ms | 658 ms | – | 833 ms | 2590 ms | Zig |
| binarytrees | 952 ms | 984 ms | 936 ms | 1016 ms | 607 ms | – | 405 ms | 537 ms | Buri |
| brainfuck | 1420 ms | 1388 ms | 1388 ms | 1344 ms | 758 ms | – | 1503 ms | 3992 ms | Go |
| bytecode_vm | 639 ms | 654 ms | 898 ms | 640 ms | 742 ms | – | 2822 ms | 11.1 s | C -O2 |
| cfold (Roc) | 707 ms | 698 ms | 3679 ms | 1206 ms | 3368 ms | 5945 ms | 1301 ms | 4834 ms | C -O3 |
| concat | 5 ms | 4 ms | 5 ms | 5 ms | 12 ms | 18 ms | 9 ms | 20 ms | C -O3 |
| concat_int | 38 ms | 38 ms | 13 ms | 12 ms | 13 ms | 13 ms | 14 ms | 13 ms | Zig |
| crc32 | 976 ms | 976 ms | 977 ms | 976 ms | 1061 ms | 1083 ms | 1070 ms | 7946 ms | C -O3 |
| csv | 426 ms | 426 ms | 283 ms | 246 ms | 405 ms | – | 613 ms | 2420 ms | Zig |
| deriv (Roc) | 359 ms | 335 ms | 994 ms | 514 ms | 936 ms | 3628 ms | 1441 ms | 1974 ms | C -O3 |
| dijkstra | 403 ms | 405 ms | 397 ms | 418 ms | 1204 ms | – | 997 ms | 1967 ms | Rust |
| dijkstra_shared | – | – | – | – | – | – | 766 ms | 1858 ms | Buri |
| editdist | 281 ms | 283 ms | 278 ms | 280 ms | 789 ms | 534 ms | 1526 ms | 6789 ms | Rust |
| fannkuch | 1520 ms | 1515 ms | 1599 ms | 1761 ms | 1566 ms | 4009 ms | 2653 ms | 8446 ms | C -O3 |
| fasta | 845 ms | 858 ms | 902 ms | 881 ms | 1110 ms | – | 1442 ms | 4240 ms | C -O2 |
| hashmap | 248 ms | 245 ms | 228 ms | 168 ms | 258 ms | – | 938 ms | 2113 ms | Zig |
| json | 1106 ms | 1097 ms | 771 ms | 516 ms | 1075 ms | – | 2318 ms | 3751 ms | Zig |
| knucleotide | 277 ms | 283 ms | 721 ms | 539 ms | 948 ms | – | 3081 ms | 10.5 s | C -O2 |
| life | 828 ms | 822 ms | 975 ms | 758 ms | 1141 ms | – | 4578 ms | 12.6 s | Zig |
| lru | 190 ms | 193 ms | 211 ms | 11.8 s | 239 ms | – | 3666 ms | 6672 ms | C -O2 |
| lz77 | 820 ms | 819 ms | 923 ms | 1003 ms | 939 ms | – | 2293 ms | 6297 ms | C -O3 |
| mandelbrot | 610 ms | 611 ms | 675 ms | 677 ms | 621 ms | – | 685 ms | 2908 ms | C -O2 |
| matmul | 9 ms | 8 ms | 8 ms | 8 ms | 11 ms | 24 ms | 27 ms | 76 ms | C -O3 |
| mergesort | 438 ms | 432 ms | 593 ms | 442 ms | 630 ms | 575 ms | 3561 ms | 7654 ms | C -O3 |
| nbody | 574 ms | 493 ms | 413 ms | 428 ms | 669 ms | – | 7091 ms | 7707 ms | Rust |
| nqueens (Roc) | 390 ms | 396 ms | 594 ms | 410 ms | 487 ms | 1029 ms | 553 ms | 1264 ms | C -O2 |
| pidigits | 1151 ms | 1152 ms | 1069 ms | 1070 ms | 1073 ms | – | 1830 ms | 2677 ms | Rust |
| pipeline | 6 ms | 5 ms | 11 ms | 8 ms | 12 ms | 16 ms | 20 ms | 34 ms | C -O3 |
| pqueue | 366 ms | 370 ms | 711 ms | 395 ms | 1237 ms | – | 603 ms | 3315 ms | C -O2 |
| primes | 68 ms | 68 ms | 68 ms | 68 ms | 56 ms | 75 ms | 89 ms | 146 ms | Go |
| queens | 76 ms | 65 ms | 63 ms | 61 ms | 62 ms | 93 ms | 92 ms | 228 ms | Zig |
| quicksort (Roc) | 236 ms | 229 ms | 224 ms | 242 ms | 493 ms | 529 ms | 648 ms | 1786 ms | Rust |
| raytracer | 476 ms | 477 ms | 497 ms | 531 ms | 469 ms | – | 425 ms | 4994 ms | Buri |
| rbtree (Roc) | 566 ms | 545 ms | 1003 ms | 528 ms | 2844 ms | 8604 ms | 819 ms | 8203 ms | Zig |
| rbtree_ck (Roc) | 222 ms | 228 ms | 718 ms | 342 ms | 554 ms | 1984 ms | 502 ms | 1951 ms | C -O2 |
| rbtree_del (Roc) | 591 ms | 595 ms | 2678 ms | 622 ms | 3210 ms | 12.3 s | 1819 ms | 8360 ms | C -O2 |
| revcomp | 775 ms | 777 ms | 820 ms | 833 ms | 934 ms | – | 1221 ms | 4074 ms | C -O2 |
| sha256 | 916 ms | 913 ms | 914 ms | 959 ms | 1220 ms | – | 3541 ms | 28.4 s | C -O3 |
| sort_std | 535 ms | 534 ms | 182 ms | 282 ms | 442 ms | – | 799 ms | 1645 ms | Rust |
| spectralnorm | 353 ms | 353 ms | 222 ms | 221 ms | 357 ms | – | 360 ms | 2326 ms | Zig |
| strbuild | 687 ms | 682 ms | 284 ms | 612 ms | 574 ms | – | 310 ms | 775 ms | Rust |
| sudoku | 554 ms | 516 ms | 814 ms | 470 ms | 984 ms | – | 2301 ms | 3718 ms | Zig |
| tokenizer | 490 ms | 491 ms | 420 ms | 471 ms | 625 ms | – | 763 ms | 2680 ms | Rust |
| treap | 1188 ms | 1131 ms | 1158 ms | 1141 ms | 1169 ms | – | 1732 ms | 4863 ms | C -O3 |
| tree_interp | 1101 ms | 1134 ms | 1243 ms | 1195 ms | 1176 ms | – | 1951 ms | 5352 ms | C -O2 |
| trie | 164 ms | 164 ms | 168 ms | 166 ms | 218 ms | – | 579 ms | 764 ms | C -O2 |
| unionfind | 211 ms | 210 ms | 200 ms | 226 ms | 287 ms | 233 ms | 445 ms | 1645 ms | Rust |
| wordcount | 286 ms | 286 ms | 349 ms | 312 ms | 317 ms | – | 1420 ms | 3258 ms | C -O3 |

## CPU time, user + sys

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 770 ms | 770 ms | 940 ms | 1810 ms | 1440 ms | 6690 ms | 2280 ms | 18.1 s |
| base64 (Roc) | 730 ms | 300 ms | 850 ms | 1420 ms | 1380 ms | 1000 ms | 1910 ms | 7600 ms |
| bfs_grid | 500 ms | 500 ms | 600 ms | 480 ms | 650 ms | – | 820 ms | 2580 ms |
| binarytrees | 940 ms | 970 ms | 920 ms | 1000 ms | 1620 ms | – | 390 ms | 520 ms |
| brainfuck | 1410 ms | 1380 ms | 1380 ms | 1330 ms | 750 ms | – | 1490 ms | 3980 ms |
| bytecode_vm | 630 ms | 640 ms | 890 ms | 630 ms | 730 ms | – | 2490 ms | 9110 ms |
| cfold (Roc) | 700 ms | 690 ms | 3670 ms | 1190 ms | 5820 ms | 5930 ms | 1290 ms | 4820 ms |
| concat | 0 ms | 0 ms | 0 ms | 0 ms | 10 ms | 10 ms | 0 ms | 10 ms |
| concat_int | 30 ms | 30 ms | 10 ms | 0 ms | 10 ms | 0 ms | 10 ms | 0 ms |
| crc32 | 970 ms | 970 ms | 970 ms | 970 ms | 1050 ms | 1070 ms | 1060 ms | 6600 ms |
| csv | 410 ms | 410 ms | 270 ms | 230 ms | 410 ms | – | 570 ms | 2050 ms |
| deriv (Roc) | 340 ms | 320 ms | 970 ms | 500 ms | 3350 ms | 3600 ms | 1270 ms | 1690 ms |
| dijkstra | 390 ms | 390 ms | 380 ms | 400 ms | 1190 ms | – | 980 ms | 1960 ms |
| dijkstra_shared | – | – | – | – | – | – | 750 ms | 1850 ms |
| editdist | 270 ms | 270 ms | 270 ms | 270 ms | 780 ms | 530 ms | 1520 ms | 6770 ms |
| fannkuch | 1510 ms | 1510 ms | 1590 ms | 1750 ms | 1560 ms | 4000 ms | 2640 ms | 8330 ms |
| fasta | 840 ms | 850 ms | 890 ms | 870 ms | 1100 ms | – | 1190 ms | 3510 ms |
| hashmap | 230 ms | 230 ms | 210 ms | 150 ms | 250 ms | – | 920 ms | 2080 ms |
| json | 1090 ms | 1080 ms | 750 ms | 500 ms | 2420 ms | – | 2300 ms | 3720 ms |
| knucleotide | 270 ms | 270 ms | 710 ms | 530 ms | 940 ms | – | 3060 ms | 10.5 s |
| life | 820 ms | 810 ms | 970 ms | 750 ms | 1130 ms | – | 2700 ms | 12.5 s |
| lru | 180 ms | 180 ms | 200 ms | 11.8 s | 230 ms | – | 2640 ms | 5040 ms |
| lz77 | 800 ms | 800 ms | 910 ms | 990 ms | 1010 ms | – | 1950 ms | 6260 ms |
| mandelbrot | 600 ms | 600 ms | 670 ms | 670 ms | 610 ms | – | 680 ms | 2890 ms |
| matmul | 0 ms | 0 ms | 0 ms | 0 ms | 0 ms | 20 ms | 10 ms | 60 ms |
| mergesort | 430 ms | 420 ms | 580 ms | 430 ms | 620 ms | 560 ms | 1110 ms | 2640 ms |
| nbody | 560 ms | 480 ms | 400 ms | 420 ms | 660 ms | – | 2800 ms | 7700 ms |
| nqueens (Roc) | 370 ms | 380 ms | 580 ms | 390 ms | 630 ms | 1020 ms | 540 ms | 1240 ms |
| pidigits | 1140 ms | 1140 ms | 1060 ms | 1060 ms | 1060 ms | – | 1590 ms | 2410 ms |
| pipeline | 0 ms | 0 ms | 0 ms | 0 ms | 0 ms | 10 ms | 10 ms | 20 ms |
| pqueue | 360 ms | 360 ms | 700 ms | 390 ms | 1230 ms | – | 580 ms | 3020 ms |
| primes | 60 ms | 60 ms | 60 ms | 60 ms | 50 ms | 70 ms | 80 ms | 130 ms |
| queens | 70 ms | 60 ms | 60 ms | 50 ms | 50 ms | 90 ms | 80 ms | 210 ms |
| quicksort (Roc) | 230 ms | 220 ms | 220 ms | 230 ms | 490 ms | 520 ms | 630 ms | 1780 ms |
| raytracer | 470 ms | 470 ms | 490 ms | 520 ms | 460 ms | – | 420 ms | 4960 ms |
| rbtree (Roc) | 550 ms | 530 ms | 990 ms | 510 ms | 16.4 s | 8590 ms | 800 ms | 6450 ms |
| rbtree_ck (Roc) | 210 ms | 210 ms | 710 ms | 320 ms | 2730 ms | 1960 ms | 480 ms | 1670 ms |
| rbtree_del (Roc) | 570 ms | 580 ms | 2660 ms | 610 ms | 18.2 s | 12.3 s | 1550 ms | 7470 ms |
| revcomp | 760 ms | 760 ms | 810 ms | 820 ms | 990 ms | – | 1200 ms | 4050 ms |
| sha256 | 910 ms | 900 ms | 900 ms | 950 ms | 1210 ms | – | 3510 ms | 28.4 s |
| sort_std | 520 ms | 520 ms | 170 ms | 270 ms | 430 ms | – | 760 ms | 1390 ms |
| spectralnorm | 340 ms | 340 ms | 210 ms | 210 ms | 350 ms | – | 350 ms | 1970 ms |
| strbuild | 660 ms | 670 ms | 270 ms | 600 ms | 570 ms | – | 300 ms | 720 ms |
| sudoku | 550 ms | 510 ms | 800 ms | 460 ms | 970 ms | – | 1960 ms | 3710 ms |
| tokenizer | 480 ms | 470 ms | 410 ms | 450 ms | 660 ms | – | 750 ms | 2670 ms |
| treap | 1170 ms | 1120 ms | 1140 ms | 1130 ms | 1240 ms | – | 1720 ms | 4380 ms |
| tree_interp | 1090 ms | 1130 ms | 1240 ms | 1190 ms | 1170 ms | – | 1800 ms | 3850 ms |
| trie | 150 ms | 150 ms | 150 ms | 150 ms | 240 ms | – | 560 ms | 750 ms |
| unionfind | 200 ms | 200 ms | 190 ms | 220 ms | 280 ms | 220 ms | 430 ms | 1630 ms |
| wordcount | 270 ms | 270 ms | 340 ms | 300 ms | 300 ms | – | 1410 ms | 2780 ms |

## Instructions retired

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 23.79 B | 23.78 B | 27.98 B | 40.21 B | 39.13 B | 127.60 B | 55.31 B | 347.93 B |
| base64 (Roc) | 11.62 B | 9.28 B | 8.56 B | 12.06 B | 10.67 B | 14.38 B | 21.57 B | 79.39 B |
| bfs_grid | 2.02 B | 2.02 B | 3.27 B | 1.67 B | 3.80 B | – | 7.15 B | 24.38 B |
| binarytrees | 23.09 B | 23.04 B | 22.71 B | 26.00 B | 30.57 B | – | 7.85 B | 9.84 B |
| brainfuck | 9.89 B | 9.89 B | 11.66 B | 9.78 B | 12.90 B | – | 14.95 B | 62.19 B |
| bytecode_vm | 8.56 B | 8.56 B | 14.78 B | 7.42 B | 13.21 B | – | 57.94 B | 120.91 B |
| cfold (Roc) | 5.24 B | 5.20 B | 63.99 B | 16.66 B | 105.97 B | 128.70 B | 15.50 B | 58.63 B |
| concat | 35.4 M | 35.3 M | 44.5 M | 43.7 M | 134.3 M | 319.2 M | 104.4 M | 341.0 M |
| concat_int | 765.7 M | 765.7 M | 260.5 M | 203.7 M | 259.6 M | 240.0 M | 235.7 M | 272.7 M |
| crc32 | 3.69 B | 3.69 B | 3.70 B | 3.70 B | 4.71 B | 3.32 B | 4.85 B | 30.00 B |
| csv | 6.27 B | 6.26 B | 4.03 B | 3.09 B | 6.29 B | – | 10.10 B | 22.35 B |
| deriv (Roc) | 3.75 B | 3.63 B | 18.64 B | 6.38 B | 29.44 B | 67.39 B | 14.10 B | 16.13 B |
| dijkstra | 1.87 B | 1.76 B | 1.51 B | 1.92 B | 10.13 B | – | 4.29 B | 14.59 B |
| dijkstra_shared | – | – | – | – | – | – | 4.28 B | 14.59 B |
| editdist | 6.41 B | 6.41 B | 5.71 B | 6.42 B | 10.53 B | 13.00 B | 36.51 B | 95.33 B |
| fannkuch | 9.91 B | 9.91 B | 9.82 B | 9.74 B | 14.66 B | 73.62 B | 43.39 B | 146.90 B |
| fasta | 3.06 B | 3.06 B | 3.46 B | 3.39 B | 5.44 B | – | 7.20 B | 26.24 B |
| hashmap | 656.9 M | 644.4 M | 1.29 B | 692.0 M | 1.84 B | – | 4.32 B | 9.17 B |
| json | 20.58 B | 20.56 B | 13.82 B | 8.09 B | 21.18 B | – | 46.41 B | 62.73 B |
| knucleotide | 3.66 B | 3.40 B | 9.58 B | 5.34 B | 12.41 B | – | 37.65 B | 88.20 B |
| life | 11.70 B | 11.70 B | 9.76 B | 9.77 B | 20.71 B | – | 31.49 B | 158.22 B |
| lru | 988.3 M | 964.1 M | 1.82 B | 100.33 B | 2.45 B | – | 9.03 B | 18.39 B |
| lz77 | 9.00 B | 9.03 B | 12.79 B | 9.17 B | 16.16 B | – | 25.19 B | 84.36 B |
| mandelbrot | 4.99 B | 4.99 B | 5.38 B | 5.37 B | 5.59 B | – | 5.53 B | 18.61 B |
| matmul | 91.5 M | 91.5 M | 103.3 M | 141.2 M | 197.2 M | 471.0 M | 300.3 M | 1.20 B |
| mergesort | 2.72 B | 2.71 B | 3.99 B | 2.81 B | 4.69 B | 3.58 B | 9.18 B | 28.57 B |
| nbody | 8.41 B | 5.77 B | 6.01 B | 5.72 B | 13.28 B | – | 27.99 B | 91.02 B |
| nqueens (Roc) | 2.78 B | 2.73 B | 6.61 B | 3.26 B | 8.78 B | 15.02 B | 5.84 B | 13.37 B |
| pidigits | 3.68 B | 3.68 B | 3.35 B | 3.35 B | 4.69 B | – | 14.03 B | 38.70 B |
| pipeline | 65.1 M | 30.1 M | 103.5 M | 115.8 M | 127.9 M | 273.1 M | 135.6 M | 315.4 M |
| pqueue | 2.83 B | 2.71 B | 3.02 B | 3.14 B | 17.20 B | – | 5.90 B | 20.17 B |
| primes | 729.4 M | 728.6 M | 731.8 M | 732.2 M | 740.3 M | 995.4 M | 821.5 M | 1.38 B |
| queens | 774.0 M | 726.8 M | 589.2 M | 547.0 M | 653.6 M | 896.5 M | 741.7 M | 2.78 B |
| quicksort (Roc) | 1.52 B | 1.52 B | 1.78 B | 2.30 B | 5.70 B | 6.12 B | 6.21 B | 24.41 B |
| raytracer | 5.22 B | 5.22 B | 6.30 B | 6.43 B | 9.22 B | – | 8.56 B | 49.77 B |
| rbtree (Roc) | 6.79 B | 6.79 B | 6.27 B | 8.54 B | 105.69 B | 189.87 B | 19.13 B | 82.34 B |
| rbtree_ck (Roc) | 2.12 B | 2.13 B | 15.63 B | 4.51 B | 26.53 B | 40.91 B | 6.63 B | 18.63 B |
| rbtree_del (Roc) | 7.29 B | 7.28 B | 67.66 B | 9.38 B | 116.84 B | 231.57 B | 27.38 B | 89.04 B |
| revcomp | 6.74 B | 6.53 B | 7.10 B | 7.93 B | 10.51 B | – | 14.58 B | 51.44 B |
| sha256 | 17.00 B | 16.93 B | 15.82 B | 15.51 B | 22.90 B | – | 77.87 B | 330.03 B |
| sort_std | 3.22 B | 3.22 B | 2.30 B | 2.79 B | 3.11 B | – | 4.99 B | 7.76 B |
| spectralnorm | 3.61 B | 3.61 B | 4.33 B | 3.98 B | 5.06 B | – | 7.94 B | 26.32 B |
| strbuild | 10.65 B | 10.65 B | 3.82 B | 6.43 B | 8.77 B | – | 3.14 B | 6.08 B |
| sudoku | 7.53 B | 6.82 B | 9.76 B | 7.04 B | 15.14 B | – | 26.28 B | 56.09 B |
| tokenizer | 3.95 B | 3.94 B | 2.96 B | 2.98 B | 5.13 B | – | 10.33 B | 27.02 B |
| treap | 1.56 B | 1.55 B | 1.71 B | 1.61 B | 2.04 B | – | 10.11 B | 19.31 B |
| tree_interp | 15.37 B | 15.02 B | 17.41 B | 17.28 B | 18.41 B | – | 29.39 B | 37.94 B |
| trie | 860.3 M | 859.2 M | 941.9 M | 836.0 M | 1.84 B | – | 3.30 B | 6.16 B |
| unionfind | 563.3 M | 554.1 M | 580.6 M | 623.9 M | 1.24 B | 860.0 M | 1.10 B | 3.77 B |
| wordcount | 2.17 B | 2.17 B | 3.27 B | 2.50 B | 3.28 B | – | 16.64 B | 25.81 B |

## Peak memory footprint

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 5.3 MiB | 5.3 MiB | 2.5 MiB | 2.5 MiB | 4.7 MiB | 3.7 MiB | 5.5 MiB | 6.2 MiB |
| base64 (Roc) | 4.6 MiB | 4.4 MiB | 4.6 MiB | 5.4 MiB | 16.9 MiB | 6.2 MiB | 11.2 MiB | 11.8 MiB |
| bfs_grid | 30.6 MiB | 30.6 MiB | 30.7 MiB | 30.7 MiB | 33.0 MiB | – | 41.4 MiB | 41.5 MiB |
| binarytrees | 17.0 MiB | 17.0 MiB | 17.1 MiB | 17.1 MiB | 38.1 MiB | – | 25.6 MiB | 25.6 MiB |
| brainfuck | 976 KiB | 976 KiB | 1.0 MiB | 1.0 MiB | 2.6 MiB | – | 1.4 MiB | 1.4 MiB |
| bytecode_vm | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.0 MiB | 2.7 MiB | – | 1.4 MiB | 1.4 MiB |
| cfold (Roc) | 28.7 MiB | 28.6 MiB | 19.1 MiB | 54.8 MiB | 59.5 MiB | 35.1 MiB | 15.0 MiB | 68.1 MiB |
| concat | 8.8 MiB | 8.8 MiB | 8.8 MiB | 8.7 MiB | 23.4 MiB | 10.4 MiB | 15.8 MiB | 15.8 MiB |
| concat_int | 8.7 MiB | 8.7 MiB | 8.7 MiB | 8.6 MiB | 19.7 MiB | 10.4 MiB | 15.8 MiB | 15.7 MiB |
| crc32 | 17.0 MiB | 17.0 MiB | 17.0 MiB | 17.0 MiB | 19.1 MiB | 17.1 MiB | 33.7 MiB | 33.7 MiB |
| csv | 67.3 MiB | 67.3 MiB | 67.0 MiB | 67.3 MiB | 191.5 MiB | – | 142.5 MiB | 142.5 MiB |
| deriv (Roc) | 1417.0 MiB | 1417.0 MiB | 978.3 MiB | 1679.3 MiB | 1234.8 MiB | 2582.1 MiB | 1543.2 MiB | 1543.3 MiB |
| dijkstra | 54.3 MiB | 54.3 MiB | 54.3 MiB | 53.7 MiB | 114.1 MiB | – | 208.5 MiB | 207.5 MiB |
| dijkstra_shared | – | – | – | – | – | – | 207.4 MiB | 207.5 MiB |
| editdist | 1.0 MiB | 1.0 MiB | 1.1 MiB | 1.1 MiB | 2.9 MiB | 1.1 MiB | 1.7 MiB | 1.7 MiB |
| fannkuch | 960 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.7 MiB | 1.1 MiB | 1.3 MiB | 1.3 MiB |
| fasta | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.0 MiB | 2.6 MiB | – | 1.4 MiB | 1.4 MiB |
| hashmap | 97.2 MiB | 97.2 MiB | 69.3 MiB | 69.4 MiB | 46.0 MiB | – | 80.0 MiB | 80.0 MiB |
| json | 321.7 MiB | 321.7 MiB | 237.8 MiB | 314.9 MiB | 716.7 MiB | – | 843.6 MiB | 843.1 MiB |
| knucleotide | 29.0 MiB | 29.0 MiB | 21.7 MiB | 19.7 MiB | 27.4 MiB | – | 48.3 MiB | 48.3 MiB |
| life | 3.0 MiB | 3.0 MiB | 3.0 MiB | 3.0 MiB | 4.7 MiB | – | 12.6 MiB | 12.6 MiB |
| lru | 15.4 MiB | 15.4 MiB | 12.0 MiB | 6.7 MiB | 12.5 MiB | – | 34.1 MiB | 34.1 MiB |
| lz77 | 94.2 MiB | 94.2 MiB | 94.2 MiB | 94.2 MiB | 137.1 MiB | – | 92.8 MiB | 91.1 MiB |
| mandelbrot | 2.9 MiB | 2.9 MiB | 2.9 MiB | 2.9 MiB | 4.6 MiB | – | 18.5 MiB | 18.5 MiB |
| matmul | 2.0 MiB | 2.0 MiB | 2.1 MiB | 2.1 MiB | 3.6 MiB | 2.1 MiB | 2.9 MiB | 2.9 MiB |
| mergesort | 46.8 MiB | 46.8 MiB | 46.8 MiB | 46.9 MiB | 49.2 MiB | 46.8 MiB | 82.1 MiB | 81.9 MiB |
| nbody | 976 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | – | 1.3 MiB | 1.3 MiB |
| nqueens (Roc) | 144.3 MiB | 144.3 MiB | 155.8 MiB | 144.0 MiB | 124.9 MiB | 217.4 MiB | 326.9 MiB | 327.9 MiB |
| pidigits | 1.2 MiB | 1.2 MiB | 1.3 MiB | 1.3 MiB | 2.9 MiB | – | 2.1 MiB | 2.1 MiB |
| pipeline | 960 KiB | 976 KiB | 1.1 MiB | 1.1 MiB | 2.8 MiB | 1.0 MiB | 1.4 MiB | 1.4 MiB |
| pqueue | 10.7 MiB | 10.7 MiB | 10.7 MiB | 10.1 MiB | 34.1 MiB | – | 17.3 MiB | 17.3 MiB |
| primes | 976 KiB | 960 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | 1.0 MiB | 1.3 MiB | 1.3 MiB |
| queens | 960 KiB | 960 KiB | 1.0 MiB | 1.0 MiB | 2.5 MiB | 1.0 MiB | 1.3 MiB | 1.3 MiB |
| quicksort (Roc) | 1.1 MiB | 1.1 MiB | 1.2 MiB | 1.2 MiB | 7.5 MiB | 1.5 MiB | 2.0 MiB | 2.0 MiB |
| raytracer | 976 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | – | 1.4 MiB | 1.4 MiB |
| rbtree (Roc) | 129.8 MiB | 129.8 MiB | 129.8 MiB | 129.8 MiB | 466.0 MiB | 650.4 MiB | 259.7 MiB | 259.8 MiB |
| rbtree_ck (Roc) | 1160.3 MiB | 1160.3 MiB | 295.7 MiB | 1158.7 MiB | 525.4 MiB | 1003.9 MiB | 717.0 MiB | 717.1 MiB |
| rbtree_del (Roc) | 97.5 MiB | 97.5 MiB | 97.6 MiB | 97.6 MiB | 351.7 MiB | 490.5 MiB | 195.1 MiB | 195.1 MiB |
| revcomp | 325.7 MiB | 325.6 MiB | 374.9 MiB | 374.2 MiB | 365.2 MiB | – | 364.1 MiB | 316.3 MiB |
| sha256 | 9.0 MiB | 9.0 MiB | 9.0 MiB | 9.1 MiB | 11.1 MiB | – | 25.7 MiB | 25.7 MiB |
| sort_std | 54.5 MiB | 54.5 MiB | 69.8 MiB | 62.2 MiB | 62.0 MiB | – | 182.6 MiB | 182.6 MiB |
| spectralnorm | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.1 MiB | 2.8 MiB | – | 1.6 MiB | 1.6 MiB |
| strbuild | 227.7 MiB | 227.7 MiB | 228.2 MiB | 227.8 MiB | 366.8 MiB | – | 389.4 MiB | 389.4 MiB |
| sudoku | 960 KiB | 960 KiB | 1008 KiB | 1.0 MiB | 2.7 MiB | – | 1.5 MiB | 1.5 MiB |
| tokenizer | 166.3 MiB | 166.3 MiB | 166.8 MiB | 166.7 MiB | 583.8 MiB | – | 536.1 MiB | 536.1 MiB |
| treap | 41.7 MiB | 41.7 MiB | 41.7 MiB | 41.7 MiB | 47.1 MiB | – | 55.7 MiB | 55.7 MiB |
| tree_interp | 992 KiB | 992 KiB | 1008 KiB | 1.0 MiB | 2.7 MiB | – | 1.4 MiB | 1.5 MiB |
| trie | 66.7 MiB | 66.7 MiB | 66.8 MiB | 66.6 MiB | 129.9 MiB | – | 103.1 MiB | 102.4 MiB |
| unionfind | 31.5 MiB | 31.5 MiB | 31.5 MiB | 31.6 MiB | 33.9 MiB | 31.6 MiB | 62.4 MiB | 62.4 MiB |
| wordcount | 55.5 MiB | 55.5 MiB | 55.3 MiB | 55.4 MiB | 57.6 MiB | – | 576.2 MiB | 577.4 MiB |

## Load during each program's runs

A language measured later than the rest of its program has its own row.

| Program | Before | After | Highest | Attempts |
|---|---:|---:|---:|---:|
| astar | 1.40 | 1.72 | 1.72 | 1 |
| astar, Buri only | 44.09 | 23.21 | 45.72 | 1 |
| astar, Buri dev only | 44.09 | 23.21 | 45.72 | 1 |
| astar, Roc only | 1.38 | 1.82 | 1.82 | 1 |
| base64 | 1.40 | 1.82 | 1.82 | 1 |
| base64, Buri only | 23.21 | 36.66 | 43.20 | 1 |
| base64, Buri dev only | 23.21 | 36.66 | 43.20 | 1 |
| base64, Roc only | 1.36 | 1.42 | 1.42 | 1 |
| bfs_grid | 1.40 | 1.68 | 1.68 | 1 |
| bfs_grid, Buri only | 36.66 | 26.88 | 36.66 | 1 |
| bfs_grid, Buri dev only | 36.66 | 26.88 | 36.66 | 1 |
| binarytrees | 1.48 | 1.95 | 1.95 | 2 |
| binarytrees, Buri only | 26.88 | 24.89 | 26.88 | 1 |
| binarytrees, Buri dev only | 26.88 | 24.89 | 26.88 | 1 |
| brainfuck | 1.49 | 1.84 | 1.84 | 2 |
| brainfuck, Buri only | 24.89 | 15.02 | 24.89 | 1 |
| brainfuck, Buri dev only | 24.89 | 15.02 | 24.89 | 1 |
| bytecode_vm | 1.39 | 1.73 | 1.73 | 1 |
| bytecode_vm, Buri only | 15.02 | 33.83 | 42.02 | 1 |
| bytecode_vm, Buri dev only | 15.02 | 33.83 | 42.02 | 1 |
| cfold | 1.36 | 2.94 | 3.02 | 5 |
| cfold, Buri only | 33.83 | 20.13 | 33.83 | 1 |
| cfold, Buri dev only | 33.83 | 20.13 | 33.83 | 1 |
| cfold, Roc only | 1.42 | 1.67 | 1.67 | 1 |
| concat | 1.49 | 1.49 | 1.49 | 1 |
| concat, Buri only | 20.13 | 20.13 | 20.13 | 1 |
| concat, Buri dev only | 20.13 | 20.13 | 20.13 | 1 |
| concat, Roc only | 1.43 | 1.43 | 1.43 | 1 |
| concat_int | 1.49 | 1.49 | 1.49 | 1 |
| concat_int, Buri only | 20.13 | 20.13 | 20.13 | 1 |
| concat_int, Buri dev only | 20.13 | 20.13 | 20.13 | 1 |
| concat_int, Roc only | 1.43 | 1.43 | 1.43 | 1 |
| crc32 | 1.49 | 1.74 | 1.74 | 1 |
| crc32, Buri only | 20.13 | 22.32 | 25.20 | 1 |
| crc32, Buri dev only | 20.13 | 22.32 | 25.20 | 1 |
| crc32, Roc only | 1.43 | 1.52 | 1.52 | 1 |
| csv | 1.29 | 1.40 | 1.40 | 1 |
| csv, Buri only | 22.32 | 20.25 | 22.32 | 1 |
| csv, Buri dev only | 22.32 | 20.25 | 22.32 | 1 |
| deriv | 1.28 | 1.49 | 1.49 | 2 |
| deriv, Buri only | 20.25 | 18.77 | 20.25 | 1 |
| deriv, Buri dev only | 20.25 | 18.77 | 20.25 | 1 |
| deriv, Roc only | 1.45 | 1.68 | 1.68 | 1 |
| dijkstra | 1.49 | 1.67 | 1.67 | 1 |
| dijkstra, Buri only | 18.77 | 14.96 | 18.77 | 1 |
| dijkstra, Buri dev only | 18.77 | 14.96 | 18.77 | 1 |
| dijkstra_shared | 14.96 | 12.17 | 14.96 | 1 |
| editdist | 1.42 | 1.78 | 1.78 | 1 |
| editdist, Buri only | 12.17 | 5.93 | 12.17 | 1 |
| editdist, Buri dev only | 12.17 | 5.93 | 12.17 | 1 |
| editdist, Roc only | 1.36 | 1.41 | 1.41 | 1 |
| fannkuch | 1.33 | 1.89 | 1.89 | 2 |
| fannkuch, Buri only | 5.93 | 21.59 | 21.59 | 1 |
| fannkuch, Buri dev only | 5.93 | 21.59 | 21.59 | 1 |
| fannkuch, Roc only | 1.41 | 1.61 | 1.61 | 1 |
| fasta | 1.42 | 1.96 | 1.96 | 1 |
| fasta, Buri only | 21.59 | 23.96 | 23.96 | 1 |
| fasta, Buri dev only | 21.59 | 23.96 | 23.96 | 1 |
| hashmap | 1.44 | 1.49 | 1.49 | 1 |
| hashmap, Buri only | 23.96 | 19.35 | 23.96 | 1 |
| hashmap, Buri dev only | 23.96 | 19.35 | 23.96 | 1 |
| json | 1.32 | 1.69 | 1.69 | 2 |
| json, Buri only | 19.35 | 13.60 | 19.35 | 1 |
| json, Buri dev only | 19.35 | 13.60 | 19.35 | 1 |
| knucleotide | 1.47 | 1.88 | 1.88 | 1 |
| knucleotide, Buri only | 13.60 | 29.48 | 29.48 | 1 |
| knucleotide, Buri dev only | 13.60 | 29.48 | 29.48 | 1 |
| life | 1.46 | 1.80 | 1.80 | 1 |
| life, Buri only | 29.48 | 13.57 | 30.17 | 1 |
| life, Buri dev only | 29.48 | 13.57 | 30.17 | 1 |
| lru | 1.48 | 2.44 | 2.44 | 5 |
| lru, Buri only | 13.57 | 25.15 | 25.15 | 1 |
| lru, Buri dev only | 13.57 | 25.15 | 25.15 | 1 |
| lz77 | 1.38 | 1.73 | 1.73 | 1 |
| lz77, Buri only | 25.15 | 15.69 | 25.65 | 1 |
| lz77, Buri dev only | 25.15 | 15.69 | 25.65 | 1 |
| mandelbrot | 1.49 | 1.70 | 1.70 | 3 |
| mandelbrot, Buri only | 15.69 | 22.69 | 22.69 | 1 |
| mandelbrot, Buri dev only | 15.69 | 22.69 | 22.69 | 1 |
| matmul | 1.42 | 1.42 | 1.42 | 1 |
| matmul, Buri only | 22.69 | 22.69 | 22.69 | 1 |
| matmul, Buri dev only | 22.69 | 22.69 | 22.69 | 1 |
| matmul, Roc only | 1.49 | 1.49 | 1.49 | 1 |
| mergesort | 1.42 | 1.76 | 1.76 | 1 |
| mergesort, Buri only | 22.69 | 60.42 | 60.42 | 1 |
| mergesort, Buri dev only | 22.69 | 60.42 | 60.42 | 1 |
| mergesort, Roc only | 1.49 | 1.49 | 1.49 | 1 |
| nbody | 1.49 | 1.82 | 1.82 | 1 |
| nbody, Buri only | 60.42 | 49.79 | 66.94 | 1 |
| nbody, Buri dev only | 60.42 | 49.79 | 66.94 | 1 |
| nqueens | 1.44 | 1.67 | 1.67 | 1 |
| nqueens, Buri only | 49.79 | 43.03 | 49.79 | 1 |
| nqueens, Buri dev only | 49.79 | 43.03 | 49.79 | 1 |
| pidigits | 1.32 | 1.62 | 1.62 | 1 |
| pidigits, Buri only | 43.03 | 33.44 | 43.03 | 1 |
| pidigits, Buri dev only | 43.03 | 33.44 | 43.03 | 1 |
| pipeline | 1.45 | 1.45 | 1.45 | 1 |
| pipeline, Buri only | 33.44 | 33.44 | 33.44 | 1 |
| pipeline, Buri dev only | 33.44 | 33.44 | 33.44 | 1 |
| pqueue | 1.45 | 1.65 | 1.65 | 1 |
| pqueue, Buri only | 33.44 | 26.81 | 33.44 | 1 |
| pqueue, Buri dev only | 33.44 | 26.81 | 33.44 | 1 |
| primes | 1.30 | 1.44 | 1.44 | 1 |
| primes, Buri only | 26.81 | 26.81 | 26.81 | 1 |
| primes, Buri dev only | 26.81 | 26.81 | 26.81 | 1 |
| queens | 1.44 | 1.44 | 1.44 | 1 |
| queens, Buri only | 26.81 | 26.66 | 26.81 | 1 |
| queens, Buri dev only | 26.81 | 26.66 | 26.81 | 1 |
| quicksort | 1.44 | 1.88 | 1.88 | 1 |
| quicksort, Buri only | 26.66 | 23.64 | 26.66 | 1 |
| quicksort, Buri dev only | 26.66 | 23.64 | 26.66 | 1 |
| raytracer | 1.34 | 1.48 | 1.48 | 1 |
| raytracer, Buri only | 23.64 | 14.71 | 23.64 | 1 |
| raytracer, Buri dev only | 23.64 | 14.71 | 23.64 | 1 |
| rbtree | 1.44 | 3.57 | 4.67 | 5 |
| rbtree, Buri only | 14.71 | 18.31 | 20.43 | 1 |
| rbtree, Buri dev only | 14.71 | 18.31 | 20.43 | 1 |
| rbtree_ck | 1.49 | 1.82 | 1.82 | 1 |
| rbtree_ck, Buri only | 18.31 | 17.80 | 18.31 | 1 |
| rbtree_ck, Buri dev only | 18.31 | 17.80 | 18.31 | 1 |
| rbtree_del | 1.47 | 2.64 | 3.71 | 5 |
| rbtree_del, Buri only | 17.80 | 13.40 | 17.80 | 1 |
| rbtree_del, Buri dev only | 17.80 | 13.40 | 17.80 | 1 |
| revcomp | 1.39 | 1.65 | 1.65 | 1 |
| revcomp, Buri only | 13.40 | 10.18 | 13.40 | 1 |
| revcomp, Buri dev only | 13.40 | 10.18 | 13.40 | 1 |
| sha256 | 1.40 | 1.72 | 1.72 | 1 |
| sha256, Buri only | 10.18 | 15.26 | 19.19 | 1 |
| sha256, Buri dev only | 10.18 | 15.26 | 19.19 | 1 |
| sort_std | 1.38 | 1.66 | 1.66 | 1 |
| sort_std, Buri only | 15.26 | 15.97 | 15.97 | 1 |
| sort_std, Buri dev only | 15.26 | 15.97 | 15.97 | 1 |
| spectralnorm | 1.44 | 1.57 | 1.57 | 1 |
| spectralnorm, Buri only | 15.97 | 16.39 | 16.39 | 1 |
| spectralnorm, Buri dev only | 15.97 | 16.39 | 16.39 | 1 |
| strbuild | 1.47 | 1.92 | 1.92 | 1 |
| strbuild, Buri only | 16.39 | 16.54 | 16.76 | 1 |
| strbuild, Buri dev only | 16.39 | 16.54 | 16.76 | 1 |
| sudoku | 1.31 | 1.50 | 1.50 | 1 |
| sudoku, Buri only | 16.54 | 16.78 | 18.63 | 1 |
| sudoku, Buri dev only | 16.54 | 16.78 | 18.63 | 1 |
| tokenizer | 1.49 | 1.60 | 1.60 | 1 |
| tokenizer, Buri only | 16.78 | 12.65 | 16.78 | 1 |
| tokenizer, Buri dev only | 16.78 | 12.65 | 16.78 | 1 |
| treap | 1.30 | 1.61 | 1.61 | 1 |
| treap, Buri only | 12.65 | 15.29 | 15.29 | 1 |
| treap, Buri dev only | 12.65 | 15.29 | 15.29 | 1 |
| tree_interp | 1.38 | 1.92 | 1.92 | 1 |
| tree_interp, Buri only | 15.29 | 24.97 | 26.22 | 1 |
| tree_interp, Buri dev only | 15.29 | 24.97 | 26.22 | 1 |
| trie | 1.37 | 1.42 | 1.42 | 1 |
| trie, Buri only | 24.97 | 22.20 | 24.97 | 1 |
| trie, Buri dev only | 24.97 | 22.20 | 24.97 | 1 |
| unionfind | 1.42 | 1.47 | 1.47 | 1 |
| unionfind, Buri only | 22.20 | 19.47 | 22.20 | 1 |
| unionfind, Buri dev only | 22.20 | 19.47 | 22.20 | 1 |
| wordcount | 1.47 | 1.55 | 1.55 | 1 |
| wordcount, Buri only | 19.47 | 19.75 | 19.75 | 1 |
| wordcount, Buri dev only | 19.47 | 19.75 | 19.75 | 1 |
