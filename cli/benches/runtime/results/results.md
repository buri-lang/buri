# Runtime benchmark results, 2026-12-13

Measured on an Apple M3 Pro (12 cores, 36 GB, macOS 26.6.2). Each figure is the best of 5 runs, and peak memory is the median peak memory footprint. The last table shows the 1-minute load during each program's runs; where it was high, instructions retired compare better than wall time.

Toolchains:

- C: Apple clang version 21.0.0 (clang-2100.3.34.2); -O2 and -O3, -std=c17
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25); -C opt-level=3 -C lto=fat -C codegen-units=1 -C strip=debuginfo
- Zig: zig 0.17.1; -O ReleaseFast
- Go: go version go1.27.4 darwin/arm64; default go build
- Roc: Roc compiler version nightly-2026-12-08-e7b92d0; roc build --opt=speed, echo platform
- Buri: buri from land/runtime-gap-4, the held-splice change on top of land/runtime-gap-3 (cargo build --release --features backend-llvm), for both columns, measured 2026-12-13 at a 1-minute load of 4–51. Compare its columns by instructions retired. The other languages are from 2026-12-10; buri build --release (LLVM) for Buri, the default dev build for Buri dev

## Geometric means relative to C -O3

Lower is better, and 1.00 equals C -O3. Each mean covers only the programs that language has, so a language with fewer programs is compared on that subset.

| Language | Programs | Wall | CPU | Instructions | Cycles | Peak memory | Binary size | Compile time | Fastest in |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| C -O2 | 49 | 1.04 | 1.03 | 1.04 | 1.03 | 1.00 | 1.00 | 1.25 | 12 |
| C -O3 | 49 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 14 |
| Rust | 49 | 1.17 | 1.16 | 1.30 | 1.19 | 0.95 | 9.17 | 25.92 | 9 |
| Zig | 49 | 1.13 | 1.15 | 1.18 | 1.14 | 1.00 | 9.61 | 70.24 | 10 |
| Go | 49 | 1.45 | 1.75 | 2.12 | 1.77 | 1.84 | 58.07 | 4.72 | 3 |
| Roc | 20 | 3.15 | 3.61 | 4.44 | 3.36 | 1.32 | 1.94 | 4.72 | 0 |
| Buri | 49 | 2.12 | 2.05 | 2.63 | 1.84 | 1.74 | 13.86 | 1.66 | 1 |
| Buri dev | 49 | 6.14 | 5.89 | 7.21 | 5.34 | 1.80 | 12.79 | 0.32 | 0 |

## Wall time, best of 5

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev | Fastest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| astar (Roc) | 776 ms | 774 ms | 951 ms | 1817 ms | 1451 ms | 6698 ms | 3304 ms | 24.1 s | C -O3 |
| base64 (Roc) | 738 ms | 308 ms | 855 ms | 1431 ms | 1207 ms | 1019 ms | 2783 ms | 7585 ms | C -O3 |
| bfs_grid | 512 ms | 512 ms | 612 ms | 487 ms | 658 ms | – | 957 ms | 2848 ms | Zig |
| binarytrees | 952 ms | 984 ms | 936 ms | 1016 ms | 607 ms | – | 454 ms | 559 ms | Buri |
| brainfuck | 1420 ms | 1388 ms | 1388 ms | 1344 ms | 758 ms | – | 1550 ms | 4210 ms | Go |
| bytecode_vm | 639 ms | 654 ms | 898 ms | 640 ms | 742 ms | – | 2373 ms | 6761 ms | C -O2 |
| cfold (Roc) | 707 ms | 698 ms | 3679 ms | 1206 ms | 3368 ms | 5945 ms | 1321 ms | 4702 ms | C -O3 |
| concat | 5 ms | 4 ms | 5 ms | 5 ms | 12 ms | 18 ms | 9 ms | 31 ms | C -O3 |
| concat_int | 38 ms | 38 ms | 13 ms | 12 ms | 13 ms | 13 ms | 14 ms | 26 ms | Zig |
| crc32 | 976 ms | 976 ms | 977 ms | 976 ms | 1061 ms | 1083 ms | 1074 ms | 5140 ms | C -O3 |
| csv | 426 ms | 426 ms | 283 ms | 246 ms | 405 ms | – | 534 ms | 1588 ms | Zig |
| deriv (Roc) | 359 ms | 335 ms | 994 ms | 514 ms | 936 ms | 3628 ms | 1290 ms | 1522 ms | C -O3 |
| dijkstra | 403 ms | 405 ms | 397 ms | 418 ms | 1204 ms | – | 731 ms | 1843 ms | Rust |
| dijkstra_shared | – | – | – | – | – | – | 754 ms | 2030 ms | Buri |
| editdist | 281 ms | 283 ms | 278 ms | 280 ms | 789 ms | 534 ms | 1609 ms | 6997 ms | Rust |
| fannkuch | 1520 ms | 1515 ms | 1599 ms | 1761 ms | 1566 ms | 4009 ms | 2703 ms | 8363 ms | C -O3 |
| fasta | 845 ms | 858 ms | 902 ms | 881 ms | 1110 ms | – | 1063 ms | 2851 ms | C -O2 |
| hashmap | 248 ms | 245 ms | 228 ms | 168 ms | 258 ms | – | 1100 ms | 2233 ms | Zig |
| json | 1106 ms | 1097 ms | 771 ms | 516 ms | 1075 ms | – | 2477 ms | 3827 ms | Zig |
| knucleotide | 277 ms | 283 ms | 721 ms | 539 ms | 948 ms | – | 2961 ms | 8911 ms | C -O2 |
| life | 828 ms | 822 ms | 975 ms | 758 ms | 1141 ms | – | 2765 ms | 15.5 s | Zig |
| lru | 190 ms | 193 ms | 211 ms | 11.8 s | 239 ms | – | 1027 ms | 3272 ms | C -O2 |
| lz77 | 820 ms | 819 ms | 923 ms | 1003 ms | 939 ms | – | 1656 ms | 7006 ms | C -O3 |
| mandelbrot | 610 ms | 611 ms | 675 ms | 677 ms | 621 ms | – | 899 ms | 2989 ms | C -O2 |
| matmul | 9 ms | 8 ms | 8 ms | 8 ms | 11 ms | 24 ms | 18 ms | 61 ms | C -O3 |
| mergesort | 438 ms | 432 ms | 593 ms | 442 ms | 630 ms | 575 ms | 924 ms | 1993 ms | C -O3 |
| nbody | 574 ms | 493 ms | 413 ms | 428 ms | 669 ms | – | 3313 ms | 10.8 s | Rust |
| nqueens (Roc) | 390 ms | 396 ms | 594 ms | 410 ms | 487 ms | 1029 ms | 679 ms | 1607 ms | C -O2 |
| pidigits | 1151 ms | 1152 ms | 1069 ms | 1070 ms | 1073 ms | – | 1331 ms | 1933 ms | Rust |
| pipeline | 6 ms | 5 ms | 11 ms | 8 ms | 12 ms | 16 ms | 20 ms | 22 ms | C -O3 |
| pqueue | 366 ms | 370 ms | 711 ms | 395 ms | 1237 ms | – | 570 ms | 3416 ms | C -O2 |
| primes | 68 ms | 68 ms | 68 ms | 68 ms | 56 ms | 75 ms | 120 ms | 133 ms | Go |
| queens | 76 ms | 65 ms | 63 ms | 61 ms | 62 ms | 93 ms | 109 ms | 205 ms | Zig |
| quicksort (Roc) | 236 ms | 229 ms | 224 ms | 242 ms | 493 ms | 529 ms | 790 ms | 11.7 s | Rust |
| raytracer | 476 ms | 477 ms | 497 ms | 531 ms | 469 ms | – | 559 ms | 5237 ms | Go |
| rbtree (Roc) | 566 ms | 545 ms | 1003 ms | 528 ms | 2844 ms | 8604 ms | 871 ms | 5264 ms | Zig |
| rbtree_ck (Roc) | 222 ms | 228 ms | 718 ms | 342 ms | 554 ms | 1984 ms | 512 ms | 1402 ms | C -O2 |
| rbtree_del (Roc) | 591 ms | 595 ms | 2678 ms | 622 ms | 3210 ms | 12.3 s | 1308 ms | 6150 ms | C -O2 |
| revcomp | 775 ms | 777 ms | 820 ms | 833 ms | 934 ms | – | 1508 ms | 4270 ms | C -O2 |
| sha256 | 916 ms | 913 ms | 914 ms | 959 ms | 1220 ms | – | 4318 ms | 30.4 s | C -O3 |
| sort_std | 535 ms | 534 ms | 182 ms | 282 ms | 442 ms | – | 721 ms | 1377 ms | Rust |
| spectralnorm | 353 ms | 353 ms | 222 ms | 221 ms | 357 ms | – | 410 ms | 1642 ms | Zig |
| strbuild | 687 ms | 682 ms | 284 ms | 612 ms | 574 ms | – | 318 ms | 717 ms | Rust |
| sudoku | 554 ms | 516 ms | 814 ms | 470 ms | 984 ms | – | 1825 ms | 3779 ms | Zig |
| tokenizer | 490 ms | 491 ms | 420 ms | 471 ms | 625 ms | – | 765 ms | 2749 ms | Rust |
| treap | 1188 ms | 1131 ms | 1158 ms | 1141 ms | 1169 ms | – | 1870 ms | 3005 ms | C -O3 |
| tree_interp | 1101 ms | 1134 ms | 1243 ms | 1195 ms | 1176 ms | – | 1584 ms | 2824 ms | C -O2 |
| trie | 164 ms | 164 ms | 168 ms | 166 ms | 218 ms | – | 338 ms | 704 ms | C -O2 |
| unionfind | 211 ms | 210 ms | 200 ms | 226 ms | 287 ms | 233 ms | 427 ms | 1420 ms | Rust |
| wordcount | 286 ms | 286 ms | 349 ms | 312 ms | 317 ms | – | 1433 ms | 1988 ms | C -O3 |

## CPU time, user + sys

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 770 ms | 770 ms | 940 ms | 1810 ms | 1440 ms | 6690 ms | 3150 ms | 22.2 s |
| base64 (Roc) | 730 ms | 300 ms | 850 ms | 1420 ms | 1380 ms | 1000 ms | 2010 ms | 7380 ms |
| bfs_grid | 500 ms | 500 ms | 600 ms | 480 ms | 650 ms | – | 940 ms | 2830 ms |
| binarytrees | 940 ms | 970 ms | 920 ms | 1000 ms | 1620 ms | – | 440 ms | 540 ms |
| brainfuck | 1410 ms | 1380 ms | 1380 ms | 1330 ms | 750 ms | – | 1540 ms | 4180 ms |
| bytecode_vm | 630 ms | 640 ms | 890 ms | 630 ms | 730 ms | – | 2360 ms | 6730 ms |
| cfold (Roc) | 700 ms | 690 ms | 3670 ms | 1190 ms | 5820 ms | 5930 ms | 1310 ms | 4690 ms |
| concat | 0 ms | 0 ms | 0 ms | 0 ms | 10 ms | 10 ms | 0 ms | 20 ms |
| concat_int | 30 ms | 30 ms | 10 ms | 0 ms | 10 ms | 0 ms | 10 ms | 10 ms |
| crc32 | 970 ms | 970 ms | 970 ms | 970 ms | 1050 ms | 1070 ms | 1060 ms | 5120 ms |
| csv | 410 ms | 410 ms | 270 ms | 230 ms | 410 ms | – | 520 ms | 1570 ms |
| deriv (Roc) | 340 ms | 320 ms | 970 ms | 500 ms | 3350 ms | 3600 ms | 1270 ms | 1510 ms |
| dijkstra | 390 ms | 390 ms | 380 ms | 400 ms | 1190 ms | – | 710 ms | 1820 ms |
| dijkstra_shared | – | – | – | – | – | – | 740 ms | 2020 ms |
| editdist | 270 ms | 270 ms | 270 ms | 270 ms | 780 ms | 530 ms | 1600 ms | 6990 ms |
| fannkuch | 1510 ms | 1510 ms | 1590 ms | 1750 ms | 1560 ms | 4000 ms | 2670 ms | 8200 ms |
| fasta | 840 ms | 850 ms | 890 ms | 870 ms | 1100 ms | – | 1050 ms | 2840 ms |
| hashmap | 230 ms | 230 ms | 210 ms | 150 ms | 250 ms | – | 1070 ms | 2210 ms |
| json | 1090 ms | 1080 ms | 750 ms | 500 ms | 2420 ms | – | 2450 ms | 3800 ms |
| knucleotide | 270 ms | 270 ms | 710 ms | 530 ms | 940 ms | – | 2920 ms | 8860 ms |
| life | 820 ms | 810 ms | 970 ms | 750 ms | 1130 ms | – | 2640 ms | 15.5 s |
| lru | 180 ms | 180 ms | 200 ms | 11.8 s | 230 ms | – | 1020 ms | 3250 ms |
| lz77 | 800 ms | 800 ms | 910 ms | 990 ms | 1010 ms | – | 1630 ms | 6880 ms |
| mandelbrot | 600 ms | 600 ms | 670 ms | 670 ms | 610 ms | – | 870 ms | 2970 ms |
| matmul | 0 ms | 0 ms | 0 ms | 0 ms | 0 ms | 20 ms | 10 ms | 50 ms |
| mergesort | 430 ms | 420 ms | 580 ms | 430 ms | 620 ms | 560 ms | 910 ms | 1970 ms |
| nbody | 560 ms | 480 ms | 400 ms | 420 ms | 660 ms | – | 2660 ms | 10.4 s |
| nqueens (Roc) | 370 ms | 380 ms | 580 ms | 390 ms | 630 ms | 1020 ms | 650 ms | 1570 ms |
| pidigits | 1140 ms | 1140 ms | 1060 ms | 1060 ms | 1060 ms | – | 1310 ms | 1900 ms |
| pipeline | 0 ms | 0 ms | 0 ms | 0 ms | 0 ms | 10 ms | 10 ms | 10 ms |
| pqueue | 360 ms | 360 ms | 700 ms | 390 ms | 1230 ms | – | 550 ms | 3020 ms |
| primes | 60 ms | 60 ms | 60 ms | 60 ms | 50 ms | 70 ms | 100 ms | 130 ms |
| queens | 70 ms | 60 ms | 60 ms | 50 ms | 50 ms | 90 ms | 90 ms | 200 ms |
| quicksort (Roc) | 230 ms | 220 ms | 220 ms | 230 ms | 490 ms | 520 ms | 690 ms | 2470 ms |
| raytracer | 470 ms | 470 ms | 490 ms | 520 ms | 460 ms | – | 500 ms | 5160 ms |
| rbtree (Roc) | 550 ms | 530 ms | 990 ms | 510 ms | 16.4 s | 8590 ms | 860 ms | 5150 ms |
| rbtree_ck (Roc) | 210 ms | 210 ms | 710 ms | 320 ms | 2730 ms | 1960 ms | 480 ms | 1370 ms |
| rbtree_del (Roc) | 570 ms | 580 ms | 2660 ms | 610 ms | 18.2 s | 12.3 s | 1290 ms | 6080 ms |
| revcomp | 760 ms | 760 ms | 810 ms | 820 ms | 990 ms | – | 1470 ms | 4250 ms |
| sha256 | 910 ms | 900 ms | 900 ms | 950 ms | 1210 ms | – | 4130 ms | 27.5 s |
| sort_std | 520 ms | 520 ms | 170 ms | 270 ms | 430 ms | – | 710 ms | 1350 ms |
| spectralnorm | 340 ms | 340 ms | 210 ms | 210 ms | 350 ms | – | 390 ms | 1630 ms |
| strbuild | 660 ms | 670 ms | 270 ms | 600 ms | 570 ms | – | 300 ms | 650 ms |
| sudoku | 550 ms | 510 ms | 800 ms | 460 ms | 970 ms | – | 1710 ms | 3720 ms |
| tokenizer | 480 ms | 470 ms | 410 ms | 450 ms | 660 ms | – | 750 ms | 2710 ms |
| treap | 1170 ms | 1120 ms | 1140 ms | 1130 ms | 1240 ms | – | 1850 ms | 2990 ms |
| tree_interp | 1090 ms | 1130 ms | 1240 ms | 1190 ms | 1170 ms | – | 1550 ms | 2820 ms |
| trie | 150 ms | 150 ms | 150 ms | 150 ms | 240 ms | – | 320 ms | 690 ms |
| unionfind | 200 ms | 200 ms | 190 ms | 220 ms | 280 ms | 220 ms | 420 ms | 1400 ms |
| wordcount | 270 ms | 270 ms | 340 ms | 300 ms | 300 ms | – | 1410 ms | 1970 ms |

## Instructions retired

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 23.79 B | 23.78 B | 27.98 B | 40.21 B | 39.13 B | 127.60 B | 55.43 B | 348.16 B |
| base64 (Roc) | 11.62 B | 9.28 B | 8.56 B | 12.06 B | 10.67 B | 14.38 B | 21.59 B | 79.38 B |
| bfs_grid | 2.02 B | 2.02 B | 3.27 B | 1.67 B | 3.80 B | – | 7.16 B | 24.39 B |
| binarytrees | 23.09 B | 23.04 B | 22.71 B | 26.00 B | 30.57 B | – | 7.85 B | 9.84 B |
| brainfuck | 9.89 B | 9.89 B | 11.66 B | 9.78 B | 12.90 B | – | 14.95 B | 62.19 B |
| bytecode_vm | 8.56 B | 8.56 B | 14.78 B | 7.42 B | 13.21 B | – | 57.93 B | 120.88 B |
| cfold (Roc) | 5.24 B | 5.20 B | 63.99 B | 16.66 B | 105.97 B | 128.70 B | 16.30 B | 59.30 B |
| concat | 35.4 M | 35.3 M | 44.5 M | 43.7 M | 134.3 M | 319.2 M | 105.0 M | 341.3 M |
| concat_int | 765.7 M | 765.7 M | 260.5 M | 203.7 M | 259.6 M | 240.0 M | 236.3 M | 273.4 M |
| crc32 | 3.69 B | 3.69 B | 3.70 B | 3.70 B | 4.71 B | 3.32 B | 4.85 B | 29.97 B |
| csv | 6.27 B | 6.26 B | 4.03 B | 3.09 B | 6.29 B | – | 10.10 B | 22.34 B |
| deriv (Roc) | 3.75 B | 3.63 B | 18.64 B | 6.38 B | 29.44 B | 67.39 B | 18.83 B | 19.47 B |
| dijkstra | 1.87 B | 1.76 B | 1.51 B | 1.92 B | 10.13 B | – | 4.29 B | 14.59 B |
| dijkstra_shared | – | – | – | – | – | – | 4.29 B | 14.59 B |
| editdist | 6.41 B | 6.41 B | 5.71 B | 6.42 B | 10.53 B | 13.00 B | 36.51 B | 95.33 B |
| fannkuch | 9.91 B | 9.91 B | 9.82 B | 9.74 B | 14.66 B | 73.62 B | 43.39 B | 146.90 B |
| fasta | 3.06 B | 3.06 B | 3.46 B | 3.39 B | 5.44 B | – | 7.19 B | 26.22 B |
| hashmap | 656.9 M | 644.4 M | 1.29 B | 692.0 M | 1.84 B | – | 4.33 B | 9.17 B |
| json | 20.58 B | 20.56 B | 13.82 B | 8.09 B | 21.18 B | – | 46.42 B | 62.66 B |
| knucleotide | 3.66 B | 3.40 B | 9.58 B | 5.34 B | 12.41 B | – | 37.65 B | 88.20 B |
| life | 11.70 B | 11.70 B | 9.76 B | 9.77 B | 20.71 B | – | 31.49 B | 158.23 B |
| lru | 988.3 M | 964.1 M | 1.82 B | 100.33 B | 2.45 B | – | 9.01 B | 18.36 B |
| lz77 | 9.00 B | 9.03 B | 12.79 B | 9.17 B | 16.16 B | – | 25.19 B | 84.39 B |
| mandelbrot | 4.99 B | 4.99 B | 5.38 B | 5.37 B | 5.59 B | – | 5.54 B | 18.62 B |
| matmul | 91.5 M | 91.5 M | 103.3 M | 141.2 M | 197.2 M | 471.0 M | 300.2 M | 1.20 B |
| mergesort | 2.72 B | 2.71 B | 3.99 B | 2.81 B | 4.69 B | 3.58 B | 9.16 B | 28.54 B |
| nbody | 8.41 B | 5.77 B | 6.01 B | 5.72 B | 13.28 B | – | 28.01 B | 91.15 B |
| nqueens (Roc) | 2.78 B | 2.73 B | 6.61 B | 3.26 B | 8.78 B | 15.02 B | 5.80 B | 13.34 B |
| pidigits | 3.68 B | 3.68 B | 3.35 B | 3.35 B | 4.69 B | – | 14.02 B | 38.69 B |
| pipeline | 65.1 M | 30.1 M | 103.5 M | 115.8 M | 127.9 M | 273.1 M | 135.7 M | 315.5 M |
| pqueue | 2.83 B | 2.71 B | 3.02 B | 3.14 B | 17.20 B | – | 5.90 B | 20.25 B |
| primes | 729.4 M | 728.6 M | 731.8 M | 732.2 M | 740.3 M | 995.4 M | 821.8 M | 1.38 B |
| queens | 774.0 M | 726.8 M | 589.2 M | 547.0 M | 653.6 M | 896.5 M | 748.1 M | 2.78 B |
| quicksort (Roc) | 1.52 B | 1.52 B | 1.78 B | 2.30 B | 5.70 B | 6.12 B | 6.22 B | 24.48 B |
| raytracer | 5.22 B | 5.22 B | 6.30 B | 6.43 B | 9.22 B | – | 8.56 B | 49.77 B |
| rbtree (Roc) | 6.79 B | 6.79 B | 6.27 B | 8.54 B | 105.69 B | 189.87 B | 19.46 B | 81.93 B |
| rbtree_ck (Roc) | 2.12 B | 2.13 B | 15.63 B | 4.51 B | 26.53 B | 40.91 B | 6.71 B | 18.48 B |
| rbtree_del (Roc) | 7.29 B | 7.28 B | 67.66 B | 9.38 B | 116.84 B | 231.57 B | 28.08 B | 88.62 B |
| revcomp | 6.74 B | 6.53 B | 7.10 B | 7.93 B | 10.51 B | – | 14.58 B | 51.47 B |
| sha256 | 17.00 B | 16.93 B | 15.82 B | 15.51 B | 22.90 B | – | 77.88 B | 330.14 B |
| sort_std | 3.22 B | 3.22 B | 2.30 B | 2.79 B | 3.11 B | – | 4.98 B | 7.75 B |
| spectralnorm | 3.61 B | 3.61 B | 4.33 B | 3.98 B | 5.06 B | – | 7.94 B | 26.31 B |
| strbuild | 10.65 B | 10.65 B | 3.82 B | 6.43 B | 8.77 B | – | 3.13 B | 6.05 B |
| sudoku | 7.53 B | 6.82 B | 9.76 B | 7.04 B | 15.14 B | – | 26.28 B | 56.09 B |
| tokenizer | 3.95 B | 3.94 B | 2.96 B | 2.98 B | 5.13 B | – | 10.29 B | 27.05 B |
| treap | 1.56 B | 1.55 B | 1.71 B | 1.61 B | 2.04 B | – | 10.12 B | 19.31 B |
| tree_interp | 15.37 B | 15.02 B | 17.41 B | 17.28 B | 18.41 B | – | 29.41 B | 37.93 B |
| trie | 860.3 M | 859.2 M | 941.9 M | 836.0 M | 1.84 B | – | 3.29 B | 6.16 B |
| unionfind | 563.3 M | 554.1 M | 580.6 M | 623.9 M | 1.24 B | 860.0 M | 1.10 B | 3.76 B |
| wordcount | 2.17 B | 2.17 B | 3.27 B | 2.50 B | 3.28 B | – | 16.67 B | 25.81 B |

## Peak memory footprint

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 5.3 MiB | 5.3 MiB | 2.5 MiB | 2.5 MiB | 4.7 MiB | 3.7 MiB | 5.6 MiB | 6.2 MiB |
| base64 (Roc) | 4.6 MiB | 4.4 MiB | 4.6 MiB | 5.4 MiB | 16.9 MiB | 6.2 MiB | 11.6 MiB | 11.7 MiB |
| bfs_grid | 30.6 MiB | 30.6 MiB | 30.7 MiB | 30.7 MiB | 33.0 MiB | – | 41.5 MiB | 41.5 MiB |
| binarytrees | 17.0 MiB | 17.0 MiB | 17.1 MiB | 17.1 MiB | 38.1 MiB | – | 25.6 MiB | 25.6 MiB |
| brainfuck | 976 KiB | 976 KiB | 1.0 MiB | 1.0 MiB | 2.6 MiB | – | 1.4 MiB | 1.4 MiB |
| bytecode_vm | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.0 MiB | 2.7 MiB | – | 1.4 MiB | 1.4 MiB |
| cfold (Roc) | 28.7 MiB | 28.6 MiB | 19.1 MiB | 54.8 MiB | 59.5 MiB | 35.1 MiB | 13.9 MiB | 62.1 MiB |
| concat | 8.8 MiB | 8.8 MiB | 8.8 MiB | 8.7 MiB | 23.4 MiB | 10.4 MiB | 15.8 MiB | 15.8 MiB |
| concat_int | 8.7 MiB | 8.7 MiB | 8.7 MiB | 8.6 MiB | 19.7 MiB | 10.4 MiB | 15.8 MiB | 15.8 MiB |
| crc32 | 17.0 MiB | 17.0 MiB | 17.0 MiB | 17.0 MiB | 19.1 MiB | 17.1 MiB | 33.7 MiB | 33.7 MiB |
| csv | 67.3 MiB | 67.3 MiB | 67.0 MiB | 67.3 MiB | 191.5 MiB | – | 142.5 MiB | 142.5 MiB |
| deriv (Roc) | 1417.0 MiB | 1417.0 MiB | 978.3 MiB | 1679.3 MiB | 1234.8 MiB | 2582.1 MiB | 1543.2 MiB | 1543.3 MiB |
| dijkstra | 54.3 MiB | 54.3 MiB | 54.3 MiB | 53.7 MiB | 114.1 MiB | – | 207.4 MiB | 207.5 MiB |
| dijkstra_shared | – | – | – | – | – | – | 207.4 MiB | 207.5 MiB |
| editdist | 1.0 MiB | 1.0 MiB | 1.1 MiB | 1.1 MiB | 2.9 MiB | 1.1 MiB | 1.7 MiB | 1.7 MiB |
| fannkuch | 960 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.7 MiB | 1.1 MiB | 1.3 MiB | 1.3 MiB |
| fasta | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.0 MiB | 2.6 MiB | – | 1.4 MiB | 1.4 MiB |
| hashmap | 97.2 MiB | 97.2 MiB | 69.3 MiB | 69.4 MiB | 46.0 MiB | – | 80.0 MiB | 80.0 MiB |
| json | 321.7 MiB | 321.7 MiB | 237.8 MiB | 314.9 MiB | 716.7 MiB | – | 843.3 MiB | 843.4 MiB |
| knucleotide | 29.0 MiB | 29.0 MiB | 21.7 MiB | 19.7 MiB | 27.4 MiB | – | 48.3 MiB | 48.3 MiB |
| life | 3.0 MiB | 3.0 MiB | 3.0 MiB | 3.0 MiB | 4.7 MiB | – | 12.6 MiB | 12.6 MiB |
| lru | 15.4 MiB | 15.4 MiB | 12.0 MiB | 6.7 MiB | 12.5 MiB | – | 34.1 MiB | 34.1 MiB |
| lz77 | 94.2 MiB | 94.2 MiB | 94.2 MiB | 94.2 MiB | 137.1 MiB | – | 92.0 MiB | 91.4 MiB |
| mandelbrot | 2.9 MiB | 2.9 MiB | 2.9 MiB | 2.9 MiB | 4.6 MiB | – | 18.5 MiB | 18.5 MiB |
| matmul | 2.0 MiB | 2.0 MiB | 2.1 MiB | 2.1 MiB | 3.6 MiB | 2.1 MiB | 2.9 MiB | 2.9 MiB |
| mergesort | 46.8 MiB | 46.8 MiB | 46.8 MiB | 46.9 MiB | 49.2 MiB | 46.8 MiB | 81.6 MiB | 81.6 MiB |
| nbody | 976 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | – | 1.3 MiB | 1.3 MiB |
| nqueens (Roc) | 144.3 MiB | 144.3 MiB | 155.8 MiB | 144.0 MiB | 124.9 MiB | 217.4 MiB | 329.0 MiB | 328.6 MiB |
| pidigits | 1.2 MiB | 1.2 MiB | 1.3 MiB | 1.3 MiB | 2.9 MiB | – | 2.0 MiB | 2.0 MiB |
| pipeline | 960 KiB | 976 KiB | 1.1 MiB | 1.1 MiB | 2.8 MiB | 1.0 MiB | 1.4 MiB | 1.4 MiB |
| pqueue | 10.7 MiB | 10.7 MiB | 10.7 MiB | 10.1 MiB | 34.1 MiB | – | 17.3 MiB | 17.3 MiB |
| primes | 976 KiB | 960 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | 1.0 MiB | 1.3 MiB | 1.3 MiB |
| queens | 960 KiB | 960 KiB | 1.0 MiB | 1.0 MiB | 2.5 MiB | 1.0 MiB | 1.3 MiB | 1.3 MiB |
| quicksort (Roc) | 1.1 MiB | 1.1 MiB | 1.2 MiB | 1.2 MiB | 7.5 MiB | 1.5 MiB | 2.1 MiB | 2.1 MiB |
| raytracer | 976 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | – | 1.3 MiB | 1.4 MiB |
| rbtree (Roc) | 129.8 MiB | 129.8 MiB | 129.8 MiB | 129.8 MiB | 466.0 MiB | 650.4 MiB | 259.7 MiB | 259.8 MiB |
| rbtree_ck (Roc) | 1160.3 MiB | 1160.3 MiB | 295.7 MiB | 1158.7 MiB | 525.4 MiB | 1003.9 MiB | 717.0 MiB | 717.1 MiB |
| rbtree_del (Roc) | 97.5 MiB | 97.5 MiB | 97.6 MiB | 97.6 MiB | 351.7 MiB | 490.5 MiB | 195.1 MiB | 195.1 MiB |
| revcomp | 325.7 MiB | 325.6 MiB | 374.9 MiB | 374.2 MiB | 365.2 MiB | – | 366.6 MiB | 318.8 MiB |
| sha256 | 9.0 MiB | 9.0 MiB | 9.0 MiB | 9.1 MiB | 11.1 MiB | – | 25.7 MiB | 25.7 MiB |
| sort_std | 54.5 MiB | 54.5 MiB | 69.8 MiB | 62.2 MiB | 62.0 MiB | – | 182.5 MiB | 182.6 MiB |
| spectralnorm | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.1 MiB | 2.8 MiB | – | 1.6 MiB | 1.6 MiB |
| strbuild | 227.7 MiB | 227.7 MiB | 228.2 MiB | 227.8 MiB | 366.8 MiB | – | 389.4 MiB | 389.4 MiB |
| sudoku | 960 KiB | 960 KiB | 1008 KiB | 1.0 MiB | 2.7 MiB | – | 1.5 MiB | 1.5 MiB |
| tokenizer | 166.3 MiB | 166.3 MiB | 166.8 MiB | 166.7 MiB | 583.8 MiB | – | 536.1 MiB | 536.1 MiB |
| treap | 41.7 MiB | 41.7 MiB | 41.7 MiB | 41.7 MiB | 47.1 MiB | – | 55.7 MiB | 55.7 MiB |
| tree_interp | 992 KiB | 992 KiB | 1008 KiB | 1.0 MiB | 2.7 MiB | – | 1.4 MiB | 1.5 MiB |
| trie | 66.7 MiB | 66.7 MiB | 66.8 MiB | 66.6 MiB | 129.9 MiB | – | 102.4 MiB | 102.4 MiB |
| unionfind | 31.5 MiB | 31.5 MiB | 31.5 MiB | 31.6 MiB | 33.9 MiB | 31.6 MiB | 62.4 MiB | 62.4 MiB |
| wordcount | 55.5 MiB | 55.5 MiB | 55.3 MiB | 55.4 MiB | 57.6 MiB | – | 576.2 MiB | 576.3 MiB |

## Load during each program's runs

A language measured later than the rest of its program has its own row.

| Program | Before | After | Highest | Attempts |
|---|---:|---:|---:|---:|
| astar | 1.40 | 1.72 | 1.72 | 1 |
| astar, Buri only | 15.82 | 27.62 | 35.89 | 1 |
| astar, Buri dev only | 15.82 | 27.62 | 35.89 | 1 |
| astar, Roc only | 1.38 | 1.82 | 1.82 | 1 |
| base64 | 1.40 | 1.82 | 1.82 | 1 |
| base64, Buri only | 27.62 | 22.35 | 30.02 | 1 |
| base64, Buri dev only | 27.62 | 22.35 | 30.02 | 1 |
| base64, Roc only | 1.36 | 1.42 | 1.42 | 1 |
| bfs_grid | 1.40 | 1.68 | 1.68 | 1 |
| bfs_grid, Buri only | 22.35 | 18.05 | 22.35 | 1 |
| bfs_grid, Buri dev only | 22.35 | 18.05 | 22.35 | 1 |
| binarytrees | 1.48 | 1.95 | 1.95 | 2 |
| binarytrees, Buri only | 18.05 | 16.18 | 18.05 | 1 |
| binarytrees, Buri dev only | 18.05 | 16.18 | 18.05 | 1 |
| brainfuck | 1.49 | 1.84 | 1.84 | 2 |
| brainfuck, Buri only | 16.18 | 11.87 | 16.18 | 1 |
| brainfuck, Buri dev only | 16.18 | 11.87 | 16.18 | 1 |
| bytecode_vm | 1.39 | 1.73 | 1.73 | 1 |
| bytecode_vm, Buri only | 11.87 | 9.63 | 11.87 | 1 |
| bytecode_vm, Buri dev only | 11.87 | 9.63 | 11.87 | 1 |
| cfold | 1.36 | 2.94 | 3.02 | 5 |
| cfold, Buri only | 9.63 | 7.36 | 9.63 | 1 |
| cfold, Buri dev only | 9.63 | 7.36 | 9.63 | 1 |
| cfold, Roc only | 1.42 | 1.67 | 1.67 | 1 |
| concat | 1.49 | 1.49 | 1.49 | 1 |
| concat, Buri only | 4.61 | 4.61 | 4.61 | 1 |
| concat, Buri dev only | 36.51 | 36.51 | 36.51 | 1 |
| concat, Roc only | 1.43 | 1.43 | 1.43 | 1 |
| concat_int | 1.49 | 1.49 | 1.49 | 1 |
| concat_int, Buri only | 4.61 | 4.61 | 4.61 | 1 |
| concat_int, Buri dev only | 36.51 | 38.07 | 38.07 | 1 |
| concat_int, Roc only | 1.43 | 1.43 | 1.43 | 1 |
| crc32 | 1.49 | 1.74 | 1.74 | 1 |
| crc32, Buri only | 7.36 | 5.97 | 7.36 | 1 |
| crc32, Buri dev only | 7.36 | 5.97 | 7.36 | 1 |
| crc32, Roc only | 1.43 | 1.52 | 1.52 | 1 |
| csv | 1.29 | 1.40 | 1.40 | 1 |
| csv, Buri only | 5.97 | 5.32 | 5.97 | 1 |
| csv, Buri dev only | 5.97 | 5.32 | 5.97 | 1 |
| deriv | 1.28 | 1.49 | 1.49 | 2 |
| deriv, Buri only | 5.32 | 5.17 | 5.32 | 1 |
| deriv, Buri dev only | 5.32 | 5.17 | 5.32 | 1 |
| deriv, Roc only | 1.45 | 1.68 | 1.68 | 1 |
| dijkstra | 1.49 | 1.67 | 1.67 | 1 |
| dijkstra, Buri only | 5.17 | 4.54 | 5.17 | 1 |
| dijkstra, Buri dev only | 5.17 | 4.54 | 5.17 | 1 |
| dijkstra_shared | 4.54 | 4.32 | 4.54 | 1 |
| editdist | 1.42 | 1.78 | 1.78 | 1 |
| editdist, Buri only | 4.32 | 7.30 | 7.30 | 1 |
| editdist, Buri dev only | 4.32 | 7.30 | 7.30 | 1 |
| editdist, Roc only | 1.36 | 1.41 | 1.41 | 1 |
| fannkuch | 1.33 | 1.89 | 1.89 | 2 |
| fannkuch, Buri only | 7.30 | 20.33 | 20.33 | 1 |
| fannkuch, Buri dev only | 7.30 | 20.33 | 20.33 | 1 |
| fannkuch, Roc only | 1.41 | 1.61 | 1.61 | 1 |
| fasta | 1.42 | 1.96 | 1.96 | 1 |
| fasta, Buri only | 20.33 | 21.73 | 23.58 | 1 |
| fasta, Buri dev only | 20.33 | 21.73 | 23.58 | 1 |
| hashmap | 1.44 | 1.49 | 1.49 | 1 |
| hashmap, Buri only | 21.73 | 24.06 | 24.06 | 1 |
| hashmap, Buri dev only | 21.73 | 24.06 | 24.06 | 1 |
| json | 1.32 | 1.69 | 1.69 | 2 |
| json, Buri only | 24.06 | 16.76 | 24.06 | 1 |
| json, Buri dev only | 24.06 | 16.76 | 24.06 | 1 |
| knucleotide | 1.47 | 1.88 | 1.88 | 1 |
| knucleotide, Buri only | 16.76 | 10.53 | 17.02 | 1 |
| knucleotide, Buri dev only | 16.76 | 10.53 | 17.02 | 1 |
| life | 1.46 | 1.80 | 1.80 | 1 |
| life, Buri only | 10.53 | 10.22 | 12.11 | 1 |
| life, Buri dev only | 10.53 | 10.22 | 12.11 | 1 |
| lru | 1.48 | 2.44 | 2.44 | 5 |
| lru, Buri only | 10.22 | 26.03 | 29.36 | 1 |
| lru, Buri dev only | 10.22 | 26.03 | 29.36 | 1 |
| lz77 | 1.38 | 1.73 | 1.73 | 1 |
| lz77, Buri only | 26.03 | 24.92 | 35.69 | 1 |
| lz77, Buri dev only | 26.03 | 24.92 | 35.69 | 1 |
| mandelbrot | 1.49 | 1.70 | 1.70 | 3 |
| mandelbrot, Buri only | 24.92 | 18.42 | 24.92 | 1 |
| mandelbrot, Buri dev only | 24.92 | 18.42 | 24.92 | 1 |
| matmul | 1.42 | 1.42 | 1.42 | 1 |
| matmul, Buri only | 13.15 | 13.15 | 13.15 | 1 |
| matmul, Buri dev only | 12.69 | 12.69 | 12.69 | 1 |
| matmul, Roc only | 1.49 | 1.49 | 1.49 | 1 |
| mergesort | 1.42 | 1.76 | 1.76 | 1 |
| mergesort, Buri only | 18.42 | 16.19 | 18.42 | 1 |
| mergesort, Buri dev only | 18.42 | 16.19 | 18.42 | 1 |
| mergesort, Roc only | 1.49 | 1.49 | 1.49 | 1 |
| nbody | 1.49 | 1.82 | 1.82 | 1 |
| nbody, Buri only | 16.19 | 21.08 | 25.28 | 1 |
| nbody, Buri dev only | 16.19 | 21.08 | 25.28 | 1 |
| nqueens | 1.44 | 1.67 | 1.67 | 1 |
| nqueens, Buri only | 21.08 | 18.71 | 21.08 | 1 |
| nqueens, Buri dev only | 21.08 | 18.71 | 21.08 | 1 |
| pidigits | 1.32 | 1.62 | 1.62 | 1 |
| pidigits, Buri only | 18.71 | 16.56 | 18.71 | 1 |
| pidigits, Buri dev only | 18.71 | 16.56 | 18.71 | 1 |
| pipeline | 1.45 | 1.45 | 1.45 | 1 |
| pipeline, Buri only | 11.37 | 11.37 | 11.37 | 1 |
| pipeline, Buri dev only | 4.91 | 4.91 | 4.91 | 1 |
| pqueue | 1.45 | 1.65 | 1.65 | 1 |
| pqueue, Buri only | 16.56 | 46.60 | 50.60 | 1 |
| pqueue, Buri dev only | 16.56 | 46.60 | 50.60 | 1 |
| primes | 1.30 | 1.44 | 1.44 | 1 |
| primes, Buri only | 11.59 | 11.59 | 11.59 | 1 |
| primes, Buri dev only | 6.26 | 6.26 | 6.26 | 1 |
| queens | 1.44 | 1.44 | 1.44 | 1 |
| queens, Buri only | 11.59 | 11.59 | 11.59 | 1 |
| queens, Buri dev only | 6.26 | 6.00 | 6.26 | 1 |
| quicksort | 1.44 | 1.88 | 1.88 | 1 |
| quicksort, Buri only | 46.60 | 42.43 | 46.60 | 1 |
| quicksort, Buri dev only | 46.60 | 42.43 | 46.60 | 1 |
| raytracer | 1.34 | 1.48 | 1.48 | 1 |
| raytracer, Buri only | 42.43 | 38.44 | 44.10 | 1 |
| raytracer, Buri dev only | 42.43 | 38.44 | 44.10 | 1 |
| rbtree | 1.44 | 3.57 | 4.67 | 5 |
| rbtree, Buri only | 38.44 | 25.50 | 38.44 | 1 |
| rbtree, Buri dev only | 38.44 | 25.50 | 38.44 | 1 |
| rbtree_ck | 1.49 | 1.82 | 1.82 | 1 |
| rbtree_ck, Buri only | 25.50 | 21.36 | 25.50 | 1 |
| rbtree_ck, Buri dev only | 25.50 | 21.36 | 25.50 | 1 |
| rbtree_del | 1.47 | 2.64 | 3.71 | 5 |
| rbtree_del, Buri only | 21.36 | 13.50 | 21.36 | 1 |
| rbtree_del, Buri dev only | 21.36 | 13.50 | 21.36 | 1 |
| revcomp | 1.39 | 1.65 | 1.65 | 1 |
| revcomp, Buri only | 13.50 | 12.61 | 13.50 | 1 |
| revcomp, Buri dev only | 13.50 | 12.61 | 13.50 | 1 |
| sha256 | 1.40 | 1.72 | 1.72 | 1 |
| sha256, Buri only | 12.61 | 11.72 | 20.44 | 1 |
| sha256, Buri dev only | 12.61 | 11.72 | 20.44 | 1 |
| sort_std | 1.38 | 1.66 | 1.66 | 1 |
| sort_std, Buri only | 11.72 | 12.66 | 12.66 | 1 |
| sort_std, Buri dev only | 11.72 | 12.66 | 12.66 | 1 |
| spectralnorm | 1.44 | 1.57 | 1.57 | 1 |
| spectralnorm, Buri only | 12.66 | 14.07 | 14.07 | 1 |
| spectralnorm, Buri dev only | 12.66 | 14.07 | 14.07 | 1 |
| strbuild | 1.47 | 1.92 | 1.92 | 1 |
| strbuild, Buri only | 14.07 | 13.67 | 14.07 | 1 |
| strbuild, Buri dev only | 14.07 | 13.67 | 14.07 | 1 |
| sudoku | 1.31 | 1.50 | 1.50 | 1 |
| sudoku, Buri only | 13.61 | 14.07 | 15.05 | 1 |
| sudoku, Buri dev only | 13.61 | 14.07 | 15.05 | 1 |
| tokenizer | 1.49 | 1.60 | 1.60 | 1 |
| tokenizer, Buri only | 14.07 | 14.37 | 16.26 | 1 |
| tokenizer, Buri dev only | 14.07 | 14.37 | 16.26 | 1 |
| treap | 1.30 | 1.61 | 1.61 | 1 |
| treap, Buri only | 14.37 | 10.67 | 14.37 | 1 |
| treap, Buri dev only | 14.37 | 10.67 | 14.37 | 1 |
| tree_interp | 1.38 | 1.92 | 1.92 | 1 |
| tree_interp, Buri only | 10.67 | 10.29 | 11.16 | 1 |
| tree_interp, Buri dev only | 10.67 | 10.29 | 11.16 | 1 |
| trie | 1.37 | 1.42 | 1.42 | 1 |
| trie, Buri only | 10.29 | 9.95 | 10.29 | 1 |
| trie, Buri dev only | 10.29 | 9.95 | 10.29 | 1 |
| unionfind | 1.42 | 1.47 | 1.47 | 1 |
| unionfind, Buri only | 9.95 | 8.71 | 9.95 | 1 |
| unionfind, Buri dev only | 9.95 | 8.71 | 9.95 | 1 |
| wordcount | 1.47 | 1.55 | 1.55 | 1 |
| wordcount, Buri only | 8.71 | 15.06 | 15.06 | 1 |
| wordcount, Buri dev only | 8.71 | 15.06 | 15.06 | 1 |
