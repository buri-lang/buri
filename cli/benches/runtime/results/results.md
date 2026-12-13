# Runtime benchmark results, 2026-12-10

Measured on an Apple M3 Pro (12 cores, 36 GB, macOS 26.6.2). Each figure is the best of 5 runs, and peak memory is the median peak memory footprint. The last table shows the 1-minute load during each program's runs; where it was high, instructions retired compare better than wall time.

Toolchains:

- C: Apple clang version 21.0.0 (clang-2100.3.34.2); -O2 and -O3, -std=c17
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25); -C opt-level=3 -C lto=fat -C codegen-units=1 -C strip=debuginfo
- Zig: zig 0.17.1; -O ReleaseFast
- Go: go version go1.27.4 darwin/arm64; default go build
- Roc: Roc compiler version nightly-2026-12-08-e7b92d0; roc build --opt=speed, echo platform
- Buri: buri at 132dc0c18 (cargo build --release --features backend-llvm, with the resident lld); buri build --release (LLVM) for Buri, the default dev build for Buri dev

## Geometric means relative to C -O3

Lower is better, and 1.00 equals C -O3. Each mean covers only the programs that language has, so a language with fewer programs is compared on that subset.

| Language | Programs | Wall | CPU | Instructions | Cycles | Peak memory | Binary size | Compile time | Fastest in |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| C -O2 | 49 | 1.04 | 1.03 | 1.04 | 1.03 | 1.00 | 1.00 | 1.25 | 12 |
| C -O3 | 49 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 1.00 | 14 |
| Rust | 49 | 1.17 | 1.16 | 1.30 | 1.19 | 0.95 | 9.17 | 25.92 | 9 |
| Zig | 49 | 1.13 | 1.15 | 1.18 | 1.14 | 1.00 | 9.61 | 70.24 | 9 |
| Go | 49 | 1.45 | 1.75 | 2.12 | 1.77 | 1.84 | 58.07 | 4.72 | 2 |
| Roc | 20 | 3.15 | 3.61 | 4.44 | 3.36 | 1.32 | 1.94 | 4.72 | 0 |
| Buri | 49 | 2.87 | 3.13 | 4.50 | 2.69 | 1.95 | 13.74 | 2.12 | 1 |
| Buri dev | 48 | 6.63 | 7.29 | 8.59 | 6.15 | 1.92 | 12.71 | 0.38 | 2 |

## Wall time, best of 5

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev | Fastest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| astar (Roc) | 776 ms | 774 ms | 951 ms | 1817 ms | 1451 ms | 6698 ms | 8725 ms | 22.7 s | C -O3 |
| base64 (Roc) | 738 ms | 308 ms | 855 ms | 1431 ms | 1207 ms | 1019 ms | 2671 ms | 6412 ms | C -O3 |
| bfs_grid | 512 ms | 512 ms | 612 ms | 487 ms | 658 ms | – | 4056 ms | 5559 ms | Zig |
| binarytrees | 952 ms | 984 ms | 936 ms | 1016 ms | 607 ms | – | 647 ms | 579 ms | Buri dev |
| brainfuck | 1420 ms | 1388 ms | 1388 ms | 1344 ms | 758 ms | – | 2164 ms | 4028 ms | Go |
| bytecode_vm | 639 ms | 654 ms | 898 ms | 640 ms | 742 ms | – | 4178 ms | 7503 ms | C -O2 |
| cfold (Roc) | 707 ms | 698 ms | 3679 ms | 1206 ms | 3368 ms | 5945 ms | 2668 ms | – | C -O3 |
| concat | 5 ms | 4 ms | 5 ms | 5 ms | 12 ms | 18 ms | 8 ms | 18 ms | C -O3 |
| concat_int | 38 ms | 38 ms | 13 ms | 12 ms | 13 ms | 13 ms | 13 ms | 12 ms | Buri dev |
| crc32 | 976 ms | 976 ms | 977 ms | 976 ms | 1061 ms | 1083 ms | 1091 ms | 5220 ms | C -O3 |
| csv | 426 ms | 426 ms | 283 ms | 246 ms | 405 ms | – | 835 ms | 1706 ms | Zig |
| deriv (Roc) | 359 ms | 335 ms | 994 ms | 514 ms | 936 ms | 3628 ms | 1433 ms | 2292 ms | C -O3 |
| dijkstra | 403 ms | 405 ms | 397 ms | 418 ms | 1204 ms | – | 17.1 s | 28.6 s | Rust |
| editdist | 281 ms | 283 ms | 278 ms | 280 ms | 789 ms | 534 ms | 2194 ms | 13.2 s | Rust |
| fannkuch | 1520 ms | 1515 ms | 1599 ms | 1761 ms | 1566 ms | 4009 ms | 6260 ms | 13.6 s | C -O3 |
| fasta | 845 ms | 858 ms | 902 ms | 881 ms | 1110 ms | – | 1350 ms | 2739 ms | C -O2 |
| hashmap | 248 ms | 245 ms | 228 ms | 168 ms | 258 ms | – | 1184 ms | 2114 ms | Zig |
| json | 1106 ms | 1097 ms | 771 ms | 516 ms | 1075 ms | – | 2500 ms | 3669 ms | Zig |
| knucleotide | 277 ms | 283 ms | 721 ms | 539 ms | 948 ms | – | 4319 ms | 13.8 s | C -O2 |
| life | 828 ms | 822 ms | 975 ms | 758 ms | 1141 ms | – | 1883 ms | 13.0 s | Zig |
| lru | 190 ms | 193 ms | 211 ms | 11.8 s | 239 ms | – | 1118 ms | 3645 ms | C -O2 |
| lz77 | 820 ms | 819 ms | 923 ms | 1003 ms | 939 ms | – | 1900 ms | 7253 ms | C -O3 |
| mandelbrot | 610 ms | 611 ms | 675 ms | 677 ms | 621 ms | – | 756 ms | 3049 ms | C -O2 |
| matmul | 9 ms | 8 ms | 8 ms | 8 ms | 11 ms | 24 ms | 17 ms | 56 ms | C -O3 |
| mergesort | 438 ms | 432 ms | 593 ms | 442 ms | 630 ms | 575 ms | 1236 ms | 2028 ms | C -O3 |
| nbody | 574 ms | 493 ms | 413 ms | 428 ms | 669 ms | – | 3139 ms | 9781 ms | Rust |
| nqueens (Roc) | 390 ms | 396 ms | 594 ms | 410 ms | 487 ms | 1029 ms | 597 ms | 1237 ms | C -O2 |
| pidigits | 1151 ms | 1152 ms | 1069 ms | 1070 ms | 1073 ms | – | 1473 ms | 2164 ms | Rust |
| pipeline | 6 ms | 5 ms | 11 ms | 8 ms | 12 ms | 16 ms | 9 ms | 20 ms | C -O3 |
| pqueue | 366 ms | 370 ms | 711 ms | 395 ms | 1237 ms | – | 21.7 s | 30.3 s | C -O2 |
| primes | 68 ms | 68 ms | 68 ms | 68 ms | 56 ms | 75 ms | 71 ms | 120 ms | Go |
| queens | 76 ms | 65 ms | 63 ms | 61 ms | 62 ms | 93 ms | 76 ms | 180 ms | Zig |
| quicksort (Roc) | 236 ms | 229 ms | 224 ms | 242 ms | 493 ms | 529 ms | 959 ms | 1999 ms | Rust |
| raytracer | 476 ms | 477 ms | 497 ms | 531 ms | 469 ms | – | 430 ms | 4980 ms | Buri |
| rbtree (Roc) | 566 ms | 545 ms | 1003 ms | 528 ms | 2844 ms | 8604 ms | 2720 ms | 4104 ms | Zig |
| rbtree_ck (Roc) | 222 ms | 228 ms | 718 ms | 342 ms | 554 ms | 1984 ms | 843 ms | 1216 ms | C -O2 |
| rbtree_del (Roc) | 591 ms | 595 ms | 2678 ms | 622 ms | 3210 ms | 12.3 s | 2998 ms | 4991 ms | C -O2 |
| revcomp | 775 ms | 777 ms | 820 ms | 833 ms | 934 ms | – | 1413 ms | 4222 ms | C -O2 |
| sha256 | 916 ms | 913 ms | 914 ms | 959 ms | 1220 ms | – | 4282 ms | 26.5 s | C -O3 |
| sort_std | 535 ms | 534 ms | 182 ms | 282 ms | 442 ms | – | 675 ms | 1137 ms | Rust |
| spectralnorm | 353 ms | 353 ms | 222 ms | 221 ms | 357 ms | – | 337 ms | 1388 ms | Zig |
| strbuild | 687 ms | 682 ms | 284 ms | 612 ms | 574 ms | – | 319 ms | 595 ms | Rust |
| sudoku | 554 ms | 516 ms | 814 ms | 470 ms | 984 ms | – | 1631 ms | 3844 ms | Zig |
| tokenizer | 490 ms | 491 ms | 420 ms | 471 ms | 625 ms | – | 873 ms | 2722 ms | Rust |
| treap | 1188 ms | 1131 ms | 1158 ms | 1141 ms | 1169 ms | – | 2484 ms | 2768 ms | C -O3 |
| tree_interp | 1101 ms | 1134 ms | 1243 ms | 1195 ms | 1176 ms | – | 2037 ms | 3683 ms | C -O2 |
| trie | 164 ms | 164 ms | 168 ms | 166 ms | 218 ms | – | 355 ms | 889 ms | C -O2 |
| unionfind | 211 ms | 210 ms | 200 ms | 226 ms | 287 ms | 233 ms | 752 ms | 2740 ms | Rust |
| wordcount | 286 ms | 286 ms | 349 ms | 312 ms | 317 ms | – | 1595 ms | 2911 ms | C -O3 |

## CPU time, user + sys

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 770 ms | 770 ms | 940 ms | 1810 ms | 1440 ms | 6690 ms | 8710 ms | 22.6 s |
| base64 (Roc) | 730 ms | 300 ms | 850 ms | 1420 ms | 1380 ms | 1000 ms | 2660 ms | 6340 ms |
| bfs_grid | 500 ms | 500 ms | 600 ms | 480 ms | 650 ms | – | 4030 ms | 5540 ms |
| binarytrees | 940 ms | 970 ms | 920 ms | 1000 ms | 1620 ms | – | 630 ms | 570 ms |
| brainfuck | 1410 ms | 1380 ms | 1380 ms | 1330 ms | 750 ms | – | 2160 ms | 4010 ms |
| bytecode_vm | 630 ms | 640 ms | 890 ms | 630 ms | 730 ms | – | 4170 ms | 7490 ms |
| cfold (Roc) | 700 ms | 690 ms | 3670 ms | 1190 ms | 5820 ms | 5930 ms | 2650 ms | – |
| concat | 0 ms | 0 ms | 0 ms | 0 ms | 10 ms | 10 ms | 0 ms | 10 ms |
| concat_int | 30 ms | 30 ms | 10 ms | 0 ms | 10 ms | 0 ms | 0 ms | 0 ms |
| crc32 | 970 ms | 970 ms | 970 ms | 970 ms | 1050 ms | 1070 ms | 1080 ms | 5200 ms |
| csv | 410 ms | 410 ms | 270 ms | 230 ms | 410 ms | – | 820 ms | 1690 ms |
| deriv (Roc) | 340 ms | 320 ms | 970 ms | 500 ms | 3350 ms | 3600 ms | 1420 ms | 2170 ms |
| dijkstra | 390 ms | 390 ms | 380 ms | 400 ms | 1190 ms | – | 17.0 s | 26.2 s |
| editdist | 270 ms | 270 ms | 270 ms | 270 ms | 780 ms | 530 ms | 2180 ms | 9940 ms |
| fannkuch | 1510 ms | 1510 ms | 1590 ms | 1750 ms | 1560 ms | 4000 ms | 6250 ms | 12.5 s |
| fasta | 840 ms | 850 ms | 890 ms | 870 ms | 1100 ms | – | 1340 ms | 2730 ms |
| hashmap | 230 ms | 230 ms | 210 ms | 150 ms | 250 ms | – | 1170 ms | 2100 ms |
| json | 1090 ms | 1080 ms | 750 ms | 500 ms | 2420 ms | – | 2480 ms | 3650 ms |
| knucleotide | 270 ms | 270 ms | 710 ms | 530 ms | 940 ms | – | 4300 ms | 13.8 s |
| life | 820 ms | 810 ms | 970 ms | 750 ms | 1130 ms | – | 1870 ms | 12.7 s |
| lru | 180 ms | 180 ms | 200 ms | 11.8 s | 230 ms | – | 1110 ms | 3610 ms |
| lz77 | 800 ms | 800 ms | 910 ms | 990 ms | 1010 ms | – | 1890 ms | 7190 ms |
| mandelbrot | 600 ms | 600 ms | 670 ms | 670 ms | 610 ms | – | 750 ms | 3030 ms |
| matmul | 0 ms | 0 ms | 0 ms | 0 ms | 0 ms | 20 ms | 10 ms | 50 ms |
| mergesort | 430 ms | 420 ms | 580 ms | 430 ms | 620 ms | 560 ms | 1220 ms | 2010 ms |
| nbody | 560 ms | 480 ms | 400 ms | 420 ms | 660 ms | – | 3130 ms | 9660 ms |
| nqueens (Roc) | 370 ms | 380 ms | 580 ms | 390 ms | 630 ms | 1020 ms | 580 ms | 1220 ms |
| pidigits | 1140 ms | 1140 ms | 1060 ms | 1060 ms | 1060 ms | – | 1460 ms | 2140 ms |
| pipeline | 0 ms | 0 ms | 0 ms | 0 ms | 0 ms | 10 ms | 0 ms | 10 ms |
| pqueue | 360 ms | 360 ms | 700 ms | 390 ms | 1230 ms | – | 21.7 s | 30.2 s |
| primes | 60 ms | 60 ms | 60 ms | 60 ms | 50 ms | 70 ms | 60 ms | 110 ms |
| queens | 70 ms | 60 ms | 60 ms | 50 ms | 50 ms | 90 ms | 70 ms | 170 ms |
| quicksort (Roc) | 230 ms | 220 ms | 220 ms | 230 ms | 490 ms | 520 ms | 950 ms | 1990 ms |
| raytracer | 470 ms | 470 ms | 490 ms | 520 ms | 460 ms | – | 420 ms | 4950 ms |
| rbtree (Roc) | 550 ms | 530 ms | 990 ms | 510 ms | 16.4 s | 8590 ms | 2700 ms | 4080 ms |
| rbtree_ck (Roc) | 210 ms | 210 ms | 710 ms | 320 ms | 2730 ms | 1960 ms | 820 ms | 1200 ms |
| rbtree_del (Roc) | 570 ms | 580 ms | 2660 ms | 610 ms | 18.2 s | 12.3 s | 2980 ms | 4930 ms |
| revcomp | 760 ms | 760 ms | 810 ms | 820 ms | 990 ms | – | 1390 ms | 4200 ms |
| sha256 | 910 ms | 900 ms | 900 ms | 950 ms | 1210 ms | – | 4260 ms | 26.4 s |
| sort_std | 520 ms | 520 ms | 170 ms | 270 ms | 430 ms | – | 650 ms | 1110 ms |
| spectralnorm | 340 ms | 340 ms | 210 ms | 210 ms | 350 ms | – | 330 ms | 1380 ms |
| strbuild | 660 ms | 670 ms | 270 ms | 600 ms | 570 ms | – | 300 ms | 570 ms |
| sudoku | 550 ms | 510 ms | 800 ms | 460 ms | 970 ms | – | 1620 ms | 3830 ms |
| tokenizer | 480 ms | 470 ms | 410 ms | 450 ms | 660 ms | – | 860 ms | 2700 ms |
| treap | 1170 ms | 1120 ms | 1140 ms | 1130 ms | 1240 ms | – | 2470 ms | 2750 ms |
| tree_interp | 1090 ms | 1130 ms | 1240 ms | 1190 ms | 1170 ms | – | 2020 ms | 3670 ms |
| trie | 150 ms | 150 ms | 150 ms | 150 ms | 240 ms | – | 340 ms | 870 ms |
| unionfind | 200 ms | 200 ms | 190 ms | 220 ms | 280 ms | 220 ms | 740 ms | 2620 ms |
| wordcount | 270 ms | 270 ms | 340 ms | 300 ms | 300 ms | – | 1570 ms | 2850 ms |

## Instructions retired

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 23.79 B | 23.78 B | 27.98 B | 40.21 B | 39.13 B | 127.60 B | 211.06 B | 399.91 B |
| base64 (Roc) | 11.62 B | 9.28 B | 8.56 B | 12.06 B | 10.67 B | 14.38 B | 44.61 B | 79.36 B |
| bfs_grid | 2.02 B | 2.02 B | 3.27 B | 1.67 B | 3.80 B | – | 67.20 B | 77.18 B |
| binarytrees | 23.09 B | 23.04 B | 22.71 B | 26.00 B | 30.57 B | – | 11.69 B | 9.88 B |
| brainfuck | 9.89 B | 9.89 B | 11.66 B | 9.78 B | 12.90 B | – | 31.33 B | 58.72 B |
| bytecode_vm | 8.56 B | 8.56 B | 14.78 B | 7.42 B | 13.21 B | – | 88.10 B | 137.90 B |
| cfold (Roc) | 5.24 B | 5.20 B | 63.99 B | 16.66 B | 105.97 B | 128.70 B | 45.25 B | – |
| concat | 35.4 M | 35.3 M | 44.5 M | 43.7 M | 134.3 M | 319.2 M | 103.8 M | 340.5 M |
| concat_int | 765.7 M | 765.7 M | 260.5 M | 203.7 M | 259.6 M | 240.0 M | 235.1 M | 272.2 M |
| crc32 | 3.69 B | 3.69 B | 3.70 B | 3.70 B | 4.71 B | 3.32 B | 5.69 B | 29.97 B |
| csv | 6.27 B | 6.26 B | 4.03 B | 3.09 B | 6.29 B | – | 15.80 B | 23.80 B |
| deriv (Roc) | 3.75 B | 3.63 B | 18.64 B | 6.38 B | 29.44 B | 67.39 B | 18.42 B | 19.90 B |
| dijkstra | 1.87 B | 1.76 B | 1.51 B | 1.92 B | 10.13 B | – | 158.11 B | 206.31 B |
| editdist | 6.41 B | 6.41 B | 5.71 B | 6.42 B | 10.53 B | 13.00 B | 49.64 B | 95.46 B |
| fannkuch | 9.91 B | 9.91 B | 9.82 B | 9.74 B | 14.66 B | 73.62 B | 115.64 B | 184.57 B |
| fasta | 3.06 B | 3.06 B | 3.46 B | 3.39 B | 5.44 B | – | 12.59 B | 26.23 B |
| hashmap | 656.9 M | 644.4 M | 1.29 B | 692.0 M | 1.84 B | – | 6.64 B | 11.10 B |
| json | 20.58 B | 20.56 B | 13.82 B | 8.09 B | 21.18 B | – | 47.90 B | 62.95 B |
| knucleotide | 3.66 B | 3.40 B | 9.58 B | 5.34 B | 12.41 B | – | 69.79 B | 113.44 B |
| life | 11.70 B | 11.70 B | 9.76 B | 9.77 B | 20.71 B | – | 31.53 B | 158.26 B |
| lru | 988.3 M | 964.1 M | 1.82 B | 100.33 B | 2.45 B | – | 12.71 B | 20.71 B |
| lz77 | 9.00 B | 9.03 B | 12.79 B | 9.17 B | 16.16 B | – | 32.82 B | 86.26 B |
| mandelbrot | 4.99 B | 4.99 B | 5.38 B | 5.37 B | 5.59 B | – | 5.53 B | 18.62 B |
| matmul | 91.5 M | 91.5 M | 103.3 M | 141.2 M | 197.2 M | 471.0 M | 299.0 M | 1.20 B |
| mergesort | 2.72 B | 2.71 B | 3.99 B | 2.81 B | 4.69 B | 3.58 B | 17.44 B | 28.56 B |
| nbody | 8.41 B | 5.77 B | 6.01 B | 5.72 B | 13.28 B | – | 42.48 B | 88.51 B |
| nqueens (Roc) | 2.78 B | 2.73 B | 6.61 B | 3.26 B | 8.78 B | 15.02 B | 5.87 B | 13.39 B |
| pidigits | 3.68 B | 3.68 B | 3.35 B | 3.35 B | 4.69 B | – | 25.02 B | 47.36 B |
| pipeline | 65.1 M | 30.1 M | 103.5 M | 115.8 M | 127.9 M | 273.1 M | 134.4 M | 314.1 M |
| pqueue | 2.83 B | 2.71 B | 3.02 B | 3.14 B | 17.20 B | – | 239.25 B | 310.81 B |
| primes | 729.4 M | 728.6 M | 731.8 M | 732.2 M | 740.3 M | 995.4 M | 820.2 M | 1.38 B |
| queens | 774.0 M | 726.8 M | 589.2 M | 547.0 M | 653.6 M | 896.5 M | 756.6 M | 2.78 B |
| quicksort (Roc) | 1.52 B | 1.52 B | 1.78 B | 2.30 B | 5.70 B | 6.12 B | 13.10 B | 28.16 B |
| raytracer | 5.22 B | 5.22 B | 6.30 B | 6.43 B | 9.22 B | – | 8.56 B | 49.77 B |
| rbtree (Roc) | 6.79 B | 6.79 B | 6.27 B | 8.54 B | 105.69 B | 189.87 B | 61.91 B | 80.36 B |
| rbtree_ck (Roc) | 2.12 B | 2.13 B | 15.63 B | 4.51 B | 26.53 B | 40.91 B | 14.38 B | 18.31 B |
| rbtree_del (Roc) | 7.29 B | 7.28 B | 67.66 B | 9.38 B | 116.84 B | 231.57 B | 68.49 B | 86.18 B |
| revcomp | 6.74 B | 6.53 B | 7.10 B | 7.93 B | 10.51 B | – | 17.65 B | 51.52 B |
| sha256 | 17.00 B | 16.93 B | 15.82 B | 15.51 B | 22.90 B | – | 90.85 B | 330.06 B |
| sort_std | 3.22 B | 3.22 B | 2.30 B | 2.79 B | 3.11 B | – | 5.54 B | 7.75 B |
| spectralnorm | 3.61 B | 3.61 B | 4.33 B | 3.98 B | 5.06 B | – | 7.94 B | 26.31 B |
| strbuild | 10.65 B | 10.65 B | 3.82 B | 6.43 B | 8.77 B | – | 3.19 B | 6.12 B |
| sudoku | 7.53 B | 6.82 B | 9.76 B | 7.04 B | 15.14 B | – | 26.75 B | 56.05 B |
| tokenizer | 3.95 B | 3.94 B | 2.96 B | 2.98 B | 5.13 B | – | 12.51 B | 27.24 B |
| treap | 1.56 B | 1.55 B | 1.71 B | 1.61 B | 2.04 B | – | 18.74 B | 24.21 B |
| tree_interp | 15.37 B | 15.02 B | 17.41 B | 17.28 B | 18.41 B | – | 47.65 B | 59.21 B |
| trie | 860.3 M | 859.2 M | 941.9 M | 836.0 M | 1.84 B | – | 4.33 B | 6.27 B |
| unionfind | 563.3 M | 554.1 M | 580.6 M | 623.9 M | 1.24 B | 860.0 M | 1.87 B | 4.30 B |
| wordcount | 2.17 B | 2.17 B | 3.27 B | 2.50 B | 3.28 B | – | 21.51 B | 29.90 B |

## Peak memory footprint

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 5.3 MiB | 5.3 MiB | 2.5 MiB | 2.5 MiB | 4.7 MiB | 3.7 MiB | 5.6 MiB | 6.5 MiB |
| base64 (Roc) | 4.6 MiB | 4.4 MiB | 4.6 MiB | 5.4 MiB | 16.9 MiB | 6.2 MiB | 7.3 MiB | 10.9 MiB |
| bfs_grid | 30.6 MiB | 30.6 MiB | 30.7 MiB | 30.7 MiB | 33.0 MiB | – | 41.7 MiB | 41.7 MiB |
| binarytrees | 17.0 MiB | 17.0 MiB | 17.1 MiB | 17.1 MiB | 38.1 MiB | – | 49.8 MiB | 25.6 MiB |
| brainfuck | 976 KiB | 976 KiB | 1.0 MiB | 1.0 MiB | 2.6 MiB | – | 1.4 MiB | 1.4 MiB |
| bytecode_vm | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.0 MiB | 2.7 MiB | – | 1.4 MiB | 1.4 MiB |
| cfold (Roc) | 28.7 MiB | 28.6 MiB | 19.1 MiB | 54.8 MiB | 59.5 MiB | 35.1 MiB | 12.9 MiB | – |
| concat | 8.8 MiB | 8.8 MiB | 8.8 MiB | 8.7 MiB | 23.4 MiB | 10.4 MiB | 15.8 MiB | 15.8 MiB |
| concat_int | 8.7 MiB | 8.7 MiB | 8.7 MiB | 8.6 MiB | 19.7 MiB | 10.4 MiB | 15.7 MiB | 15.7 MiB |
| crc32 | 17.0 MiB | 17.0 MiB | 17.0 MiB | 17.0 MiB | 19.1 MiB | 17.1 MiB | 33.6 MiB | 33.6 MiB |
| csv | 67.3 MiB | 67.3 MiB | 67.0 MiB | 67.3 MiB | 191.5 MiB | – | 142.5 MiB | 142.5 MiB |
| deriv (Roc) | 1417.0 MiB | 1417.0 MiB | 978.3 MiB | 1679.3 MiB | 1234.8 MiB | 2582.1 MiB | 1543.2 MiB | 1543.4 MiB |
| dijkstra | 54.3 MiB | 54.3 MiB | 54.3 MiB | 53.7 MiB | 114.1 MiB | – | 421.1 MiB | 418.1 MiB |
| editdist | 1.0 MiB | 1.0 MiB | 1.1 MiB | 1.1 MiB | 2.9 MiB | 1.1 MiB | 1.7 MiB | 1.7 MiB |
| fannkuch | 960 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.7 MiB | 1.1 MiB | 1.2 MiB | 1.3 MiB |
| fasta | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.0 MiB | 2.6 MiB | – | 1.3 MiB | 1.3 MiB |
| hashmap | 97.2 MiB | 97.2 MiB | 69.3 MiB | 69.4 MiB | 46.0 MiB | – | 80.0 MiB | 80.0 MiB |
| json | 321.7 MiB | 321.7 MiB | 237.8 MiB | 314.9 MiB | 716.7 MiB | – | 842.5 MiB | 842.5 MiB |
| knucleotide | 29.0 MiB | 29.0 MiB | 21.7 MiB | 19.7 MiB | 27.4 MiB | – | 48.3 MiB | 48.3 MiB |
| life | 3.0 MiB | 3.0 MiB | 3.0 MiB | 3.0 MiB | 4.7 MiB | – | 12.5 MiB | 12.5 MiB |
| lru | 15.4 MiB | 15.4 MiB | 12.0 MiB | 6.7 MiB | 12.5 MiB | – | 26.3 MiB | 26.3 MiB |
| lz77 | 94.2 MiB | 94.2 MiB | 94.2 MiB | 94.2 MiB | 137.1 MiB | – | 91.1 MiB | 91.1 MiB |
| mandelbrot | 2.9 MiB | 2.9 MiB | 2.9 MiB | 2.9 MiB | 4.6 MiB | – | 18.5 MiB | 18.5 MiB |
| matmul | 2.0 MiB | 2.0 MiB | 2.1 MiB | 2.1 MiB | 3.6 MiB | 2.1 MiB | 2.9 MiB | 2.9 MiB |
| mergesort | 46.8 MiB | 46.8 MiB | 46.8 MiB | 46.9 MiB | 49.2 MiB | 46.8 MiB | 79.5 MiB | 79.5 MiB |
| nbody | 976 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | – | 1.2 MiB | 1.3 MiB |
| nqueens (Roc) | 144.3 MiB | 144.3 MiB | 155.8 MiB | 144.0 MiB | 124.9 MiB | 217.4 MiB | 326.8 MiB | 326.8 MiB |
| pidigits | 1.2 MiB | 1.2 MiB | 1.3 MiB | 1.3 MiB | 2.9 MiB | – | 2.0 MiB | 2.0 MiB |
| pipeline | 960 KiB | 976 KiB | 1.1 MiB | 1.1 MiB | 2.8 MiB | 1.0 MiB | 1.4 MiB | 1.4 MiB |
| pqueue | 10.7 MiB | 10.7 MiB | 10.7 MiB | 10.1 MiB | 34.1 MiB | – | 467.8 MiB | 467.8 MiB |
| primes | 976 KiB | 960 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | 1.0 MiB | 1.2 MiB | 1.2 MiB |
| queens | 960 KiB | 960 KiB | 1.0 MiB | 1.0 MiB | 2.5 MiB | 1.0 MiB | 1.3 MiB | 1.3 MiB |
| quicksort (Roc) | 1.1 MiB | 1.1 MiB | 1.2 MiB | 1.2 MiB | 7.5 MiB | 1.5 MiB | 2.0 MiB | 2.0 MiB |
| raytracer | 976 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | – | 1.3 MiB | 1.3 MiB |
| rbtree (Roc) | 129.8 MiB | 129.8 MiB | 129.8 MiB | 129.8 MiB | 466.0 MiB | 650.4 MiB | 518.2 MiB | 259.9 MiB |
| rbtree_ck (Roc) | 1160.3 MiB | 1160.3 MiB | 295.7 MiB | 1158.7 MiB | 525.4 MiB | 1003.9 MiB | 809.3 MiB | 717.1 MiB |
| rbtree_del (Roc) | 97.5 MiB | 97.5 MiB | 97.6 MiB | 97.6 MiB | 351.7 MiB | 490.5 MiB | 388.9 MiB | 195.1 MiB |
| revcomp | 325.7 MiB | 325.6 MiB | 374.9 MiB | 374.2 MiB | 365.2 MiB | – | 364.1 MiB | 316.3 MiB |
| sha256 | 9.0 MiB | 9.0 MiB | 9.0 MiB | 9.1 MiB | 11.1 MiB | – | 25.7 MiB | 25.7 MiB |
| sort_std | 54.5 MiB | 54.5 MiB | 69.8 MiB | 62.2 MiB | 62.0 MiB | – | 180.5 MiB | 180.5 MiB |
| spectralnorm | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.1 MiB | 2.8 MiB | – | 1.5 MiB | 1.5 MiB |
| strbuild | 227.7 MiB | 227.7 MiB | 228.2 MiB | 227.8 MiB | 366.8 MiB | – | 389.4 MiB | 389.4 MiB |
| sudoku | 960 KiB | 960 KiB | 1008 KiB | 1.0 MiB | 2.7 MiB | – | 1.4 MiB | 1.6 MiB |
| tokenizer | 166.3 MiB | 166.3 MiB | 166.8 MiB | 166.7 MiB | 583.8 MiB | – | 536.1 MiB | 536.0 MiB |
| treap | 41.7 MiB | 41.7 MiB | 41.7 MiB | 41.7 MiB | 47.1 MiB | – | 110.1 MiB | 55.7 MiB |
| tree_interp | 992 KiB | 992 KiB | 1008 KiB | 1.0 MiB | 2.7 MiB | – | 1.4 MiB | 1.4 MiB |
| trie | 66.7 MiB | 66.7 MiB | 66.8 MiB | 66.6 MiB | 129.9 MiB | – | 102.3 MiB | 102.3 MiB |
| unionfind | 31.5 MiB | 31.5 MiB | 31.5 MiB | 31.6 MiB | 33.9 MiB | 31.6 MiB | 62.3 MiB | 62.4 MiB |
| wordcount | 55.5 MiB | 55.5 MiB | 55.3 MiB | 55.4 MiB | 57.6 MiB | – | 576.2 MiB | 576.2 MiB |

## Load during each program's runs

A language measured later than the rest of its program has its own row.

| Program | Before | After | Highest | Attempts |
|---|---:|---:|---:|---:|
| astar | 1.40 | 1.72 | 1.72 | 1 |
| astar, Buri only | 5.28 | 4.72 | 5.28 | 1 |
| astar, Buri dev only | 7.36 | 8.12 | 10.12 | 1 |
| astar, Roc only | 1.38 | 1.82 | 1.82 | 1 |
| base64 | 1.40 | 1.82 | 1.82 | 1 |
| base64, Buri only | 4.72 | 4.34 | 4.72 | 1 |
| base64, Buri dev only | 8.12 | 10.15 | 10.68 | 1 |
| base64, Roc only | 1.36 | 1.42 | 1.42 | 1 |
| bfs_grid | 1.40 | 1.68 | 1.68 | 1 |
| bfs_grid, Buri only | 4.34 | 4.24 | 4.34 | 1 |
| bfs_grid, Buri dev only | 10.15 | 8.94 | 10.15 | 1 |
| binarytrees | 1.48 | 1.95 | 1.95 | 2 |
| binarytrees, Buri only | 4.24 | 4.14 | 4.24 | 1 |
| binarytrees, Buri dev only | 8.94 | 8.62 | 8.94 | 1 |
| brainfuck | 1.49 | 1.84 | 1.84 | 2 |
| brainfuck, Buri only | 4.14 | 3.97 | 4.14 | 1 |
| brainfuck, Buri dev only | 8.62 | 7.78 | 8.62 | 1 |
| bytecode_vm | 1.39 | 1.73 | 1.73 | 1 |
| bytecode_vm, Buri only | 3.97 | 3.65 | 3.97 | 1 |
| bytecode_vm, Buri dev only | 7.78 | 6.20 | 7.78 | 1 |
| cfold | 1.36 | 2.94 | 3.02 | 5 |
| cfold, Buri only | 3.65 | 4.17 | 4.17 | 1 |
| cfold, Roc only | 1.42 | 1.67 | 1.67 | 1 |
| concat | 1.49 | 1.49 | 1.49 | 1 |
| concat, Buri only | 1.43 | 1.43 | 1.43 | 1 |
| concat, Buri dev only | 1.43 | 1.43 | 1.43 | 1 |
| concat, Roc only | 1.43 | 1.43 | 1.43 | 1 |
| concat_int | 1.49 | 1.49 | 1.49 | 1 |
| concat_int, Buri only | 1.43 | 1.43 | 1.43 | 1 |
| concat_int, Buri dev only | 1.43 | 1.43 | 1.43 | 1 |
| concat_int, Roc only | 1.43 | 1.43 | 1.43 | 1 |
| crc32 | 1.49 | 1.74 | 1.74 | 1 |
| crc32, Buri only | 4.17 | 4.32 | 4.32 | 1 |
| crc32, Buri dev only | 6.20 | 8.31 | 8.65 | 1 |
| crc32, Roc only | 1.43 | 1.52 | 1.52 | 1 |
| csv | 1.29 | 1.40 | 1.40 | 1 |
| csv, Buri only | 4.32 | 4.45 | 4.45 | 1 |
| csv, Buri dev only | 8.31 | 8.76 | 9.09 | 1 |
| deriv | 1.28 | 1.49 | 1.49 | 2 |
| deriv, Buri only | 4.45 | 4.69 | 4.69 | 1 |
| deriv, Buri dev only | 8.76 | 9.37 | 9.37 | 1 |
| deriv, Roc only | 1.45 | 1.68 | 1.68 | 1 |
| dijkstra | 1.49 | 1.67 | 1.67 | 1 |
| dijkstra, Buri only | 4.69 | 8.02 | 8.38 | 1 |
| dijkstra, Buri dev only | 9.37 | 14.33 | 16.65 | 1 |
| editdist | 1.42 | 1.78 | 1.78 | 1 |
| editdist, Buri only | 8.02 | 7.43 | 8.02 | 1 |
| editdist, Buri dev only | 14.33 | 20.16 | 21.11 | 1 |
| editdist, Roc only | 1.36 | 1.41 | 1.41 | 1 |
| fannkuch | 1.33 | 1.89 | 1.89 | 2 |
| fannkuch, Buri only | 7.43 | 6.71 | 7.43 | 1 |
| fannkuch, Buri dev only | 20.16 | 20.26 | 20.26 | 1 |
| fannkuch, Roc only | 1.41 | 1.61 | 1.61 | 1 |
| fasta | 1.42 | 1.96 | 1.96 | 1 |
| fasta, Buri only | 6.71 | 6.29 | 6.71 | 1 |
| fasta, Buri dev only | 20.26 | 19.09 | 21.50 | 1 |
| hashmap | 1.44 | 1.49 | 1.49 | 1 |
| hashmap, Buri only | 6.29 | 6.27 | 6.29 | 1 |
| hashmap, Buri dev only | 19.09 | 16.30 | 19.09 | 1 |
| json | 1.32 | 1.69 | 1.69 | 2 |
| json, Buri only | 6.27 | 6.19 | 6.41 | 1 |
| json, Buri dev only | 16.30 | 13.00 | 16.30 | 1 |
| knucleotide | 1.47 | 1.88 | 1.88 | 1 |
| knucleotide, Buri only | 6.02 | 5.38 | 6.02 | 1 |
| knucleotide, Buri dev only | 13.00 | 7.45 | 13.00 | 1 |
| life | 1.46 | 1.80 | 1.80 | 1 |
| life, Buri only | 5.38 | 5.25 | 5.38 | 1 |
| life, Buri dev only | 7.45 | 8.00 | 8.17 | 1 |
| lru | 1.48 | 2.44 | 2.44 | 5 |
| lru, Buri only | 5.25 | 5.37 | 5.37 | 1 |
| lru, Buri dev only | 8.00 | 7.03 | 8.00 | 1 |
| lz77 | 1.38 | 1.73 | 1.73 | 1 |
| lz77, Buri only | 5.37 | 5.31 | 5.37 | 1 |
| lz77, Buri dev only | 7.03 | 7.12 | 7.16 | 1 |
| mandelbrot | 1.49 | 1.70 | 1.70 | 3 |
| mandelbrot, Buri only | 5.31 | 5.13 | 5.31 | 1 |
| mandelbrot, Buri dev only | 7.12 | 7.16 | 7.26 | 1 |
| matmul | 1.42 | 1.42 | 1.42 | 1 |
| matmul, Buri only | 1.43 | 1.43 | 1.43 | 1 |
| matmul, Buri dev only | 1.43 | 1.43 | 1.43 | 1 |
| matmul, Roc only | 1.49 | 1.49 | 1.49 | 1 |
| mergesort | 1.42 | 1.76 | 1.76 | 1 |
| mergesort, Buri only | 5.13 | 4.87 | 5.13 | 1 |
| mergesort, Buri dev only | 7.16 | 7.12 | 7.23 | 1 |
| mergesort, Roc only | 1.49 | 1.49 | 1.49 | 1 |
| nbody | 1.49 | 1.82 | 1.82 | 1 |
| nbody, Buri only | 4.87 | 4.46 | 4.87 | 1 |
| nbody, Buri dev only | 7.12 | 12.33 | 12.53 | 1 |
| nqueens | 1.44 | 1.67 | 1.67 | 1 |
| nqueens, Buri only | 4.34 | 4.34 | 4.34 | 1 |
| nqueens, Buri dev only | 12.33 | 11.52 | 12.33 | 1 |
| pidigits | 1.32 | 1.62 | 1.62 | 1 |
| pidigits, Buri only | 4.34 | 4.29 | 4.34 | 1 |
| pidigits, Buri dev only | 11.52 | 10.74 | 11.52 | 1 |
| pipeline | 1.45 | 1.45 | 1.45 | 1 |
| pipeline, Buri only | 1.43 | 1.43 | 1.43 | 1 |
| pipeline, Buri dev only | 1.43 | 1.43 | 1.43 | 1 |
| pqueue | 1.45 | 1.65 | 1.65 | 1 |
| pqueue, Buri only | 4.29 | 6.24 | 6.48 | 1 |
| pqueue, Buri dev only | 10.74 | 5.51 | 10.74 | 1 |
| primes | 1.30 | 1.44 | 1.44 | 1 |
| primes, Buri only | 1.43 | 1.43 | 1.43 | 1 |
| primes, Buri dev only | 1.43 | 1.43 | 1.43 | 1 |
| queens | 1.44 | 1.44 | 1.44 | 1 |
| queens, Buri only | 1.43 | 1.43 | 1.43 | 1 |
| queens, Buri dev only | 1.43 | 1.43 | 1.43 | 1 |
| quicksort | 1.44 | 1.88 | 1.88 | 1 |
| quicksort, Buri only | 6.24 | 6.06 | 6.24 | 1 |
| quicksort, Buri dev only | 5.51 | 5.13 | 5.51 | 1 |
| raytracer | 1.34 | 1.48 | 1.48 | 1 |
| raytracer, Buri only | 6.06 | 5.97 | 6.06 | 1 |
| raytracer, Buri dev only | 5.13 | 4.78 | 5.13 | 1 |
| rbtree | 1.44 | 3.57 | 4.67 | 5 |
| rbtree, Buri only | 5.97 | 5.89 | 6.06 | 1 |
| rbtree, Buri dev only | 4.78 | 4.84 | 5.00 | 1 |
| rbtree_ck | 1.49 | 1.82 | 1.82 | 1 |
| rbtree_ck, Buri only | 5.89 | 5.74 | 5.89 | 1 |
| rbtree_ck, Buri dev only | 4.84 | 4.71 | 4.84 | 1 |
| rbtree_del | 1.47 | 2.64 | 3.71 | 5 |
| rbtree_del, Buri only | 5.74 | 5.52 | 5.74 | 1 |
| rbtree_del, Buri dev only | 4.71 | 10.50 | 11.40 | 1 |
| revcomp | 1.39 | 1.65 | 1.65 | 1 |
| revcomp, Buri only | 5.52 | 5.52 | 5.52 | 1 |
| revcomp, Buri dev only | 10.50 | 9.14 | 10.50 | 1 |
| sha256 | 1.40 | 1.72 | 1.72 | 1 |
| sha256, Buri only | 5.52 | 6.30 | 6.30 | 1 |
| sha256, Buri dev only | 9.14 | 8.57 | 10.56 | 1 |
| sort_std | 1.38 | 1.66 | 1.66 | 1 |
| sort_std, Buri only | 6.30 | 6.52 | 6.52 | 1 |
| sort_std, Buri dev only | 8.57 | 8.61 | 8.61 | 1 |
| spectralnorm | 1.44 | 1.57 | 1.57 | 1 |
| spectralnorm, Buri only | 6.52 | 6.52 | 6.52 | 1 |
| spectralnorm, Buri dev only | 8.61 | 7.98 | 8.61 | 1 |
| strbuild | 1.47 | 1.92 | 1.92 | 1 |
| strbuild, Buri only | 6.52 | 6.56 | 6.56 | 1 |
| strbuild, Buri dev only | 7.98 | 7.74 | 7.98 | 1 |
| sudoku | 1.31 | 1.50 | 1.50 | 1 |
| sudoku, Buri only | 6.56 | 6.46 | 6.67 | 1 |
| sudoku, Buri dev only | 7.74 | 7.17 | 7.74 | 1 |
| tokenizer | 1.49 | 1.60 | 1.60 | 1 |
| tokenizer, Buri only | 6.46 | 7.22 | 7.22 | 1 |
| tokenizer, Buri dev only | 7.17 | 6.19 | 7.17 | 1 |
| treap | 1.30 | 1.61 | 1.61 | 1 |
| treap, Buri only | 7.22 | 7.45 | 8.25 | 1 |
| treap, Buri dev only | 6.19 | 6.41 | 6.41 | 1 |
| tree_interp | 1.38 | 1.92 | 1.92 | 1 |
| tree_interp, Buri only | 7.45 | 7.00 | 7.45 | 1 |
| tree_interp, Buri dev only | 6.41 | 6.71 | 6.71 | 1 |
| trie | 1.37 | 1.42 | 1.42 | 1 |
| trie, Buri only | 7.00 | 7.64 | 7.64 | 1 |
| trie, Buri dev only | 6.71 | 6.68 | 6.71 | 1 |
| unionfind | 1.42 | 1.47 | 1.47 | 1 |
| unionfind, Buri only | 7.64 | 7.67 | 7.67 | 1 |
| unionfind, Buri dev only | 6.68 | 10.40 | 10.40 | 1 |
| wordcount | 1.47 | 1.55 | 1.55 | 1 |
| wordcount, Buri only | 7.67 | 7.10 | 7.67 | 1 |
| wordcount, Buri dev only | 10.40 | 11.63 | 12.03 | 1 |
