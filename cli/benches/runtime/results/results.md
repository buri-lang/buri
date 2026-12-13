# Runtime benchmark results, 2026-12-13

Measured on an Apple M3 Pro (12 cores, 36 GB, macOS 26.6.2). Each figure is the best of 5 runs, and peak memory is the median peak memory footprint. The last table shows the 1-minute load during each program's runs; where it was high, instructions retired compare better than wall time.

Toolchains:

- C: Apple clang version 21.0.0 (clang-2100.3.34.2); -O2 and -O3, -std=c17
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25); -C opt-level=3 -C lto=fat -C codegen-units=1 -C strip=debuginfo
- Zig: zig 0.17.1; -O ReleaseFast
- Go: go version go1.27.4 darwin/arm64; default go build
- Roc: Roc compiler version nightly-2026-12-08-e7b92d0; roc build --opt=speed, echo platform
- Buri: buri at f49370099 (cargo build --release --features backend-llvm, with the resident lld) for astar, base64, binarytrees, cfold, dijkstra, dijkstra_shared, fannkuch, fasta, mergesort, quicksort, rbtree, rbtree_ck, rbtree_del, revcomp, treap and unionfind, measured 2026-12-13 at a 1-minute load of 8–56; at e18e8db70 for bfs_grid, bytecode_vm, crc32, csv, editdist, json, knucleotide, lz77, pqueue, sha256, sort_std, strbuild, tokenizer and trie, measured 2026-12-13 at a load of 8–81; at e21a309d2 for tree_interp, deriv and nqueens, measured 2026-12-12 at a load of 12–45; the other programs at d129b925f, measured 2026-12-12 at a load of 3–73. Compare its columns by instructions retired. The other languages are from 2026-12-10; buri build --release (LLVM) for Buri, the default dev build for Buri dev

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
| Buri | 49 | 2.23 | 2.10 | 2.71 | 1.91 | 1.73 | 13.86 | 1.72 | 2 |
| Buri dev | 49 | 6.37 | 6.08 | 7.21 | 5.46 | 1.79 | 12.80 | 0.36 | 0 |

## Wall time, best of 5

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev | Fastest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| astar (Roc) | 776 ms | 774 ms | 951 ms | 1817 ms | 1451 ms | 6698 ms | 5997 ms | 18.6 s | C -O3 |
| base64 (Roc) | 738 ms | 308 ms | 855 ms | 1431 ms | 1207 ms | 1019 ms | 1578 ms | 5936 ms | C -O3 |
| bfs_grid | 512 ms | 512 ms | 612 ms | 487 ms | 658 ms | – | 1363 ms | 2709 ms | Zig |
| binarytrees | 952 ms | 984 ms | 936 ms | 1016 ms | 607 ms | – | 423 ms | 546 ms | Buri |
| brainfuck | 1420 ms | 1388 ms | 1388 ms | 1344 ms | 758 ms | – | 1562 ms | 13.2 s | Go |
| bytecode_vm | 639 ms | 654 ms | 898 ms | 640 ms | 742 ms | – | 2888 ms | 6625 ms | C -O2 |
| cfold (Roc) | 707 ms | 698 ms | 3679 ms | 1206 ms | 3368 ms | 5945 ms | 1365 ms | 5261 ms | C -O3 |
| concat | 5 ms | 4 ms | 5 ms | 5 ms | 12 ms | 18 ms | 18 ms | 31 ms | C -O3 |
| concat_int | 38 ms | 38 ms | 13 ms | 12 ms | 13 ms | 13 ms | 24 ms | 26 ms | Zig |
| crc32 | 976 ms | 976 ms | 977 ms | 976 ms | 1061 ms | 1083 ms | 1082 ms | 5200 ms | C -O3 |
| csv | 426 ms | 426 ms | 283 ms | 246 ms | 405 ms | – | 548 ms | 1892 ms | Zig |
| deriv (Roc) | 359 ms | 335 ms | 994 ms | 514 ms | 936 ms | 3628 ms | 1270 ms | 1563 ms | C -O3 |
| dijkstra | 403 ms | 405 ms | 397 ms | 418 ms | 1204 ms | – | 1104 ms | 4327 ms | Rust |
| dijkstra_shared | – | – | – | – | – | – | 1642 ms | 3322 ms | Buri |
| editdist | 281 ms | 283 ms | 278 ms | 280 ms | 789 ms | 534 ms | 1601 ms | 6802 ms | Rust |
| fannkuch | 1520 ms | 1515 ms | 1599 ms | 1761 ms | 1566 ms | 4009 ms | 3335 ms | 9704 ms | C -O3 |
| fasta | 845 ms | 858 ms | 902 ms | 881 ms | 1110 ms | – | 3087 ms | 4893 ms | C -O2 |
| hashmap | 248 ms | 245 ms | 228 ms | 168 ms | 258 ms | – | 1738 ms | 3493 ms | Zig |
| json | 1106 ms | 1097 ms | 771 ms | 516 ms | 1075 ms | – | 2256 ms | 3659 ms | Zig |
| knucleotide | 277 ms | 283 ms | 721 ms | 539 ms | 948 ms | – | 2613 ms | 11.0 s | C -O2 |
| life | 828 ms | 822 ms | 975 ms | 758 ms | 1141 ms | – | 1893 ms | 17.3 s | Zig |
| lru | 190 ms | 193 ms | 211 ms | 11.8 s | 239 ms | – | 2750 ms | 5900 ms | C -O2 |
| lz77 | 820 ms | 819 ms | 923 ms | 1003 ms | 939 ms | – | 1678 ms | 11.4 s | C -O3 |
| mandelbrot | 610 ms | 611 ms | 675 ms | 677 ms | 621 ms | – | 780 ms | 3092 ms | C -O2 |
| matmul | 9 ms | 8 ms | 8 ms | 8 ms | 11 ms | 24 ms | 18 ms | 61 ms | C -O3 |
| mergesort | 438 ms | 432 ms | 593 ms | 442 ms | 630 ms | 575 ms | 1064 ms | 2167 ms | C -O3 |
| nbody | 574 ms | 493 ms | 413 ms | 428 ms | 669 ms | – | 1929 ms | 7872 ms | Rust |
| nqueens (Roc) | 390 ms | 396 ms | 594 ms | 410 ms | 487 ms | 1029 ms | 565 ms | 1308 ms | C -O2 |
| pidigits | 1151 ms | 1152 ms | 1069 ms | 1070 ms | 1073 ms | – | 1290 ms | 1683 ms | Rust |
| pipeline | 6 ms | 5 ms | 11 ms | 8 ms | 12 ms | 16 ms | 10 ms | 22 ms | C -O3 |
| pqueue | 366 ms | 370 ms | 711 ms | 395 ms | 1237 ms | – | 552 ms | 2157 ms | C -O2 |
| primes | 68 ms | 68 ms | 68 ms | 68 ms | 56 ms | 75 ms | 78 ms | 133 ms | Go |
| queens | 76 ms | 65 ms | 63 ms | 61 ms | 62 ms | 93 ms | 85 ms | 205 ms | Zig |
| quicksort (Roc) | 236 ms | 229 ms | 224 ms | 242 ms | 493 ms | 529 ms | 660 ms | 1751 ms | Rust |
| raytracer | 476 ms | 477 ms | 497 ms | 531 ms | 469 ms | – | 419 ms | 5032 ms | Buri |
| rbtree (Roc) | 566 ms | 545 ms | 1003 ms | 528 ms | 2844 ms | 8604 ms | 866 ms | 4535 ms | Zig |
| rbtree_ck (Roc) | 222 ms | 228 ms | 718 ms | 342 ms | 554 ms | 1984 ms | 426 ms | 1217 ms | C -O2 |
| rbtree_del (Roc) | 591 ms | 595 ms | 2678 ms | 622 ms | 3210 ms | 12.3 s | 1253 ms | 5259 ms | C -O2 |
| revcomp | 775 ms | 777 ms | 820 ms | 833 ms | 934 ms | – | 1258 ms | 4293 ms | C -O2 |
| sha256 | 916 ms | 913 ms | 914 ms | 959 ms | 1220 ms | – | 6258 ms | 26.6 s | C -O3 |
| sort_std | 535 ms | 534 ms | 182 ms | 282 ms | 442 ms | – | 717 ms | 2285 ms | Rust |
| spectralnorm | 353 ms | 353 ms | 222 ms | 221 ms | 357 ms | – | 344 ms | 1386 ms | Zig |
| strbuild | 687 ms | 682 ms | 284 ms | 612 ms | 574 ms | – | 460 ms | 825 ms | Rust |
| sudoku | 554 ms | 516 ms | 814 ms | 470 ms | 984 ms | – | 1591 ms | 3765 ms | Zig |
| tokenizer | 490 ms | 491 ms | 420 ms | 471 ms | 625 ms | – | 848 ms | 2927 ms | Rust |
| treap | 1188 ms | 1131 ms | 1158 ms | 1141 ms | 1169 ms | – | 1883 ms | 3165 ms | C -O3 |
| tree_interp | 1101 ms | 1134 ms | 1243 ms | 1195 ms | 1176 ms | – | 2345 ms | 2950 ms | C -O2 |
| trie | 164 ms | 164 ms | 168 ms | 166 ms | 218 ms | – | 446 ms | 857 ms | C -O2 |
| unionfind | 211 ms | 210 ms | 200 ms | 226 ms | 287 ms | 233 ms | 413 ms | 1906 ms | Rust |
| wordcount | 286 ms | 286 ms | 349 ms | 312 ms | 317 ms | – | 1393 ms | 1985 ms | C -O3 |

## CPU time, user + sys

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 770 ms | 770 ms | 940 ms | 1810 ms | 1440 ms | 6690 ms | 5980 ms | 18.4 s |
| base64 (Roc) | 730 ms | 300 ms | 850 ms | 1420 ms | 1380 ms | 1000 ms | 1570 ms | 5880 ms |
| bfs_grid | 500 ms | 500 ms | 600 ms | 480 ms | 650 ms | – | 1330 ms | 2690 ms |
| binarytrees | 940 ms | 970 ms | 920 ms | 1000 ms | 1620 ms | – | 410 ms | 530 ms |
| brainfuck | 1410 ms | 1380 ms | 1380 ms | 1330 ms | 750 ms | – | 1550 ms | 5970 ms |
| bytecode_vm | 630 ms | 640 ms | 890 ms | 630 ms | 730 ms | – | 2860 ms | 6570 ms |
| cfold (Roc) | 700 ms | 690 ms | 3670 ms | 1190 ms | 5820 ms | 5930 ms | 1340 ms | 5230 ms |
| concat | 0 ms | 0 ms | 0 ms | 0 ms | 10 ms | 10 ms | 0 ms | 20 ms |
| concat_int | 30 ms | 30 ms | 10 ms | 0 ms | 10 ms | 0 ms | 10 ms | 10 ms |
| crc32 | 970 ms | 970 ms | 970 ms | 970 ms | 1050 ms | 1070 ms | 1070 ms | 5170 ms |
| csv | 410 ms | 410 ms | 270 ms | 230 ms | 410 ms | – | 540 ms | 1850 ms |
| deriv (Roc) | 340 ms | 320 ms | 970 ms | 500 ms | 3350 ms | 3600 ms | 1250 ms | 1550 ms |
| dijkstra | 390 ms | 390 ms | 380 ms | 400 ms | 1190 ms | – | 1090 ms | 3860 ms |
| dijkstra_shared | – | – | – | – | – | – | 1600 ms | 3280 ms |
| editdist | 270 ms | 270 ms | 270 ms | 270 ms | 780 ms | 530 ms | 1590 ms | 6790 ms |
| fannkuch | 1510 ms | 1510 ms | 1590 ms | 1750 ms | 1560 ms | 4000 ms | 3280 ms | 9430 ms |
| fasta | 840 ms | 850 ms | 890 ms | 870 ms | 1100 ms | – | 1260 ms | 3640 ms |
| hashmap | 230 ms | 230 ms | 210 ms | 150 ms | 250 ms | – | 1410 ms | 2940 ms |
| json | 1090 ms | 1080 ms | 750 ms | 500 ms | 2420 ms | – | 2240 ms | 3640 ms |
| knucleotide | 270 ms | 270 ms | 710 ms | 530 ms | 940 ms | – | 2600 ms | 10.2 s |
| life | 820 ms | 810 ms | 970 ms | 750 ms | 1130 ms | – | 1880 ms | 15.4 s |
| lru | 180 ms | 180 ms | 200 ms | 11.8 s | 230 ms | – | 2200 ms | 4890 ms |
| lz77 | 800 ms | 800 ms | 910 ms | 990 ms | 1010 ms | – | 1630 ms | 9820 ms |
| mandelbrot | 600 ms | 600 ms | 670 ms | 670 ms | 610 ms | – | 770 ms | 3070 ms |
| matmul | 0 ms | 0 ms | 0 ms | 0 ms | 0 ms | 20 ms | 10 ms | 50 ms |
| mergesort | 430 ms | 420 ms | 580 ms | 430 ms | 620 ms | 560 ms | 1020 ms | 2150 ms |
| nbody | 560 ms | 480 ms | 400 ms | 420 ms | 660 ms | – | 1920 ms | 7850 ms |
| nqueens (Roc) | 370 ms | 380 ms | 580 ms | 390 ms | 630 ms | 1020 ms | 550 ms | 1250 ms |
| pidigits | 1140 ms | 1140 ms | 1060 ms | 1060 ms | 1060 ms | – | 1280 ms | 1670 ms |
| pipeline | 0 ms | 0 ms | 0 ms | 0 ms | 0 ms | 10 ms | 0 ms | 10 ms |
| pqueue | 360 ms | 360 ms | 700 ms | 390 ms | 1230 ms | – | 540 ms | 2150 ms |
| primes | 60 ms | 60 ms | 60 ms | 60 ms | 50 ms | 70 ms | 70 ms | 130 ms |
| queens | 70 ms | 60 ms | 60 ms | 50 ms | 50 ms | 90 ms | 80 ms | 200 ms |
| quicksort (Roc) | 230 ms | 220 ms | 220 ms | 230 ms | 490 ms | 520 ms | 650 ms | 1740 ms |
| raytracer | 470 ms | 470 ms | 490 ms | 520 ms | 460 ms | – | 410 ms | 5020 ms |
| rbtree (Roc) | 550 ms | 530 ms | 990 ms | 510 ms | 16.4 s | 8590 ms | 840 ms | 4520 ms |
| rbtree_ck (Roc) | 210 ms | 210 ms | 710 ms | 320 ms | 2730 ms | 1960 ms | 410 ms | 1200 ms |
| rbtree_del (Roc) | 570 ms | 580 ms | 2660 ms | 610 ms | 18.2 s | 12.3 s | 1230 ms | 5210 ms |
| revcomp | 760 ms | 760 ms | 810 ms | 820 ms | 990 ms | – | 1240 ms | 4280 ms |
| sha256 | 910 ms | 900 ms | 900 ms | 950 ms | 1210 ms | – | 4940 ms | 26.5 s |
| sort_std | 520 ms | 520 ms | 170 ms | 270 ms | 430 ms | – | 700 ms | 1530 ms |
| spectralnorm | 340 ms | 340 ms | 210 ms | 210 ms | 350 ms | – | 340 ms | 1380 ms |
| strbuild | 660 ms | 670 ms | 270 ms | 600 ms | 570 ms | – | 310 ms | 730 ms |
| sudoku | 550 ms | 510 ms | 800 ms | 460 ms | 970 ms | – | 1580 ms | 3750 ms |
| tokenizer | 480 ms | 470 ms | 410 ms | 450 ms | 660 ms | – | 830 ms | 2900 ms |
| treap | 1170 ms | 1120 ms | 1140 ms | 1130 ms | 1240 ms | – | 1860 ms | 3140 ms |
| tree_interp | 1090 ms | 1130 ms | 1240 ms | 1190 ms | 1170 ms | – | 1890 ms | 2920 ms |
| trie | 150 ms | 150 ms | 150 ms | 150 ms | 240 ms | – | 430 ms | 840 ms |
| unionfind | 200 ms | 200 ms | 190 ms | 220 ms | 280 ms | 220 ms | 400 ms | 1880 ms |
| wordcount | 270 ms | 270 ms | 340 ms | 300 ms | 300 ms | – | 1380 ms | 1960 ms |

## Instructions retired

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 23.79 B | 23.78 B | 27.98 B | 40.21 B | 39.13 B | 127.60 B | 92.78 B | 347.93 B |
| base64 (Roc) | 11.62 B | 9.28 B | 8.56 B | 12.06 B | 10.67 B | 14.38 B | 21.49 B | 79.36 B |
| bfs_grid | 2.02 B | 2.02 B | 3.27 B | 1.67 B | 3.80 B | – | 12.36 B | 24.40 B |
| binarytrees | 23.09 B | 23.04 B | 22.71 B | 26.00 B | 30.57 B | – | 7.54 B | 9.85 B |
| brainfuck | 9.89 B | 9.89 B | 11.66 B | 9.78 B | 12.90 B | – | 16.40 B | 62.22 B |
| bytecode_vm | 8.56 B | 8.56 B | 14.78 B | 7.42 B | 13.21 B | – | 60.01 B | 120.92 B |
| cfold (Roc) | 5.24 B | 5.20 B | 63.99 B | 16.66 B | 105.97 B | 128.70 B | 16.18 B | 58.84 B |
| concat | 35.4 M | 35.3 M | 44.5 M | 43.7 M | 134.3 M | 319.2 M | 104.7 M | 341.3 M |
| concat_int | 765.7 M | 765.7 M | 260.5 M | 203.7 M | 259.6 M | 240.0 M | 236.4 M | 273.4 M |
| crc32 | 3.69 B | 3.69 B | 3.70 B | 3.70 B | 4.71 B | 3.32 B | 4.90 B | 29.98 B |
| csv | 6.27 B | 6.26 B | 4.03 B | 3.09 B | 6.29 B | – | 10.31 B | 22.39 B |
| deriv (Roc) | 3.75 B | 3.63 B | 18.64 B | 6.38 B | 29.44 B | 67.39 B | 18.18 B | 19.45 B |
| dijkstra | 1.87 B | 1.76 B | 1.51 B | 1.92 B | 10.13 B | – | 4.33 B | 14.62 B |
| dijkstra_shared | – | – | – | – | – | – | 4.35 B | 14.60 B |
| editdist | 6.41 B | 6.41 B | 5.71 B | 6.42 B | 10.53 B | 13.00 B | 36.15 B | 95.33 B |
| fannkuch | 9.91 B | 9.91 B | 9.82 B | 9.74 B | 14.66 B | 73.62 B | 46.97 B | 146.98 B |
| fasta | 3.06 B | 3.06 B | 3.46 B | 3.39 B | 5.44 B | – | 7.12 B | 26.25 B |
| hashmap | 656.9 M | 644.4 M | 1.29 B | 692.0 M | 1.84 B | – | 4.28 B | 9.19 B |
| json | 20.58 B | 20.56 B | 13.82 B | 8.09 B | 21.18 B | – | 46.34 B | 62.65 B |
| knucleotide | 3.66 B | 3.40 B | 9.58 B | 5.34 B | 12.41 B | – | 37.05 B | 88.21 B |
| life | 11.70 B | 11.70 B | 9.76 B | 9.77 B | 20.71 B | – | 31.53 B | 158.26 B |
| lru | 988.3 M | 964.1 M | 1.82 B | 100.33 B | 2.45 B | – | 9.01 B | 18.39 B |
| lz77 | 9.00 B | 9.03 B | 12.79 B | 9.17 B | 16.16 B | – | 25.58 B | 84.41 B |
| mandelbrot | 4.99 B | 4.99 B | 5.38 B | 5.37 B | 5.59 B | – | 5.53 B | 18.61 B |
| matmul | 91.5 M | 91.5 M | 103.3 M | 141.2 M | 197.2 M | 471.0 M | 300.3 M | 1.20 B |
| mergesort | 2.72 B | 2.71 B | 3.99 B | 2.81 B | 4.69 B | 3.58 B | 9.17 B | 28.56 B |
| nbody | 8.41 B | 5.77 B | 6.01 B | 5.72 B | 13.28 B | – | 28.30 B | 91.02 B |
| nqueens (Roc) | 2.78 B | 2.73 B | 6.61 B | 3.26 B | 8.78 B | 15.02 B | 5.83 B | 13.34 B |
| pidigits | 3.68 B | 3.68 B | 3.35 B | 3.35 B | 4.69 B | – | 14.02 B | 38.69 B |
| pipeline | 65.1 M | 30.1 M | 103.5 M | 115.8 M | 127.9 M | 273.1 M | 135.7 M | 315.5 M |
| pqueue | 2.83 B | 2.71 B | 3.02 B | 3.14 B | 17.20 B | – | 6.05 B | 20.17 B |
| primes | 729.4 M | 728.6 M | 731.8 M | 732.2 M | 740.3 M | 995.4 M | 821.5 M | 1.38 B |
| queens | 774.0 M | 726.8 M | 589.2 M | 547.0 M | 653.6 M | 896.5 M | 758.0 M | 2.78 B |
| quicksort (Roc) | 1.52 B | 1.52 B | 1.78 B | 2.30 B | 5.70 B | 6.12 B | 7.31 B | 24.41 B |
| raytracer | 5.22 B | 5.22 B | 6.30 B | 6.43 B | 9.22 B | – | 8.56 B | 49.77 B |
| rbtree (Roc) | 6.79 B | 6.79 B | 6.27 B | 8.54 B | 105.69 B | 189.87 B | 19.37 B | 81.27 B |
| rbtree_ck (Roc) | 2.12 B | 2.13 B | 15.63 B | 4.51 B | 26.53 B | 40.91 B | 6.58 B | 18.34 B |
| rbtree_del (Roc) | 7.29 B | 7.28 B | 67.66 B | 9.38 B | 116.84 B | 231.57 B | 27.99 B | 87.89 B |
| revcomp | 6.74 B | 6.53 B | 7.10 B | 7.93 B | 10.51 B | – | 14.53 B | 51.46 B |
| sha256 | 17.00 B | 16.93 B | 15.82 B | 15.51 B | 22.90 B | – | 77.79 B | 330.05 B |
| sort_std | 3.22 B | 3.22 B | 2.30 B | 2.79 B | 3.11 B | – | 5.02 B | 7.77 B |
| spectralnorm | 3.61 B | 3.61 B | 4.33 B | 3.98 B | 5.06 B | – | 7.94 B | 26.31 B |
| strbuild | 10.65 B | 10.65 B | 3.82 B | 6.43 B | 8.77 B | – | 3.16 B | 6.10 B |
| sudoku | 7.53 B | 6.82 B | 9.76 B | 7.04 B | 15.14 B | – | 26.94 B | 56.09 B |
| tokenizer | 3.95 B | 3.94 B | 2.96 B | 2.98 B | 5.13 B | – | 10.58 B | 27.06 B |
| treap | 1.56 B | 1.55 B | 1.71 B | 1.61 B | 2.04 B | – | 10.03 B | 19.24 B |
| tree_interp | 15.37 B | 15.02 B | 17.41 B | 17.28 B | 18.41 B | – | 29.55 B | 37.93 B |
| trie | 860.3 M | 859.2 M | 941.9 M | 836.0 M | 1.84 B | – | 3.29 B | 6.15 B |
| unionfind | 563.3 M | 554.1 M | 580.6 M | 623.9 M | 1.24 B | 860.0 M | 1.12 B | 3.78 B |
| wordcount | 2.17 B | 2.17 B | 3.27 B | 2.50 B | 3.28 B | – | 16.51 B | 25.78 B |

## Peak memory footprint

| Program | C -O2 | C -O3 | Rust | Zig | Go | Roc | Buri | Buri dev |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| astar (Roc) | 5.3 MiB | 5.3 MiB | 2.5 MiB | 2.5 MiB | 4.7 MiB | 3.7 MiB | 5.6 MiB | 5.9 MiB |
| base64 (Roc) | 4.6 MiB | 4.4 MiB | 4.6 MiB | 5.4 MiB | 16.9 MiB | 6.2 MiB | 6.9 MiB | 8.9 MiB |
| bfs_grid | 30.6 MiB | 30.6 MiB | 30.7 MiB | 30.7 MiB | 33.0 MiB | – | 41.5 MiB | 41.5 MiB |
| binarytrees | 17.0 MiB | 17.0 MiB | 17.1 MiB | 17.1 MiB | 38.1 MiB | – | 25.6 MiB | 25.6 MiB |
| brainfuck | 976 KiB | 976 KiB | 1.0 MiB | 1.0 MiB | 2.6 MiB | – | 1.4 MiB | 1.4 MiB |
| bytecode_vm | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.0 MiB | 2.7 MiB | – | 1.4 MiB | 1.4 MiB |
| cfold (Roc) | 28.7 MiB | 28.6 MiB | 19.1 MiB | 54.8 MiB | 59.5 MiB | 35.1 MiB | 13.9 MiB | 62.2 MiB |
| concat | 8.8 MiB | 8.8 MiB | 8.8 MiB | 8.7 MiB | 23.4 MiB | 10.4 MiB | 15.8 MiB | 15.8 MiB |
| concat_int | 8.7 MiB | 8.7 MiB | 8.7 MiB | 8.6 MiB | 19.7 MiB | 10.4 MiB | 15.8 MiB | 15.8 MiB |
| crc32 | 17.0 MiB | 17.0 MiB | 17.0 MiB | 17.0 MiB | 19.1 MiB | 17.1 MiB | 33.7 MiB | 33.7 MiB |
| csv | 67.3 MiB | 67.3 MiB | 67.0 MiB | 67.3 MiB | 191.5 MiB | – | 142.5 MiB | 142.5 MiB |
| deriv (Roc) | 1417.0 MiB | 1417.0 MiB | 978.3 MiB | 1679.3 MiB | 1234.8 MiB | 2582.1 MiB | 1543.3 MiB | 1543.3 MiB |
| dijkstra | 54.3 MiB | 54.3 MiB | 54.3 MiB | 53.7 MiB | 114.1 MiB | – | 207.4 MiB | 209.0 MiB |
| dijkstra_shared | – | – | – | – | – | – | 208.5 MiB | 208.0 MiB |
| editdist | 1.0 MiB | 1.0 MiB | 1.1 MiB | 1.1 MiB | 2.9 MiB | 1.1 MiB | 1.8 MiB | 1.7 MiB |
| fannkuch | 960 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.7 MiB | 1.1 MiB | 1.3 MiB | 1.3 MiB |
| fasta | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.0 MiB | 2.6 MiB | – | 1.3 MiB | 1.4 MiB |
| hashmap | 97.2 MiB | 97.2 MiB | 69.3 MiB | 69.4 MiB | 46.0 MiB | – | 80.0 MiB | 80.0 MiB |
| json | 321.7 MiB | 321.7 MiB | 237.8 MiB | 314.9 MiB | 716.7 MiB | – | 842.6 MiB | 842.6 MiB |
| knucleotide | 29.0 MiB | 29.0 MiB | 21.7 MiB | 19.7 MiB | 27.4 MiB | – | 48.3 MiB | 48.3 MiB |
| life | 3.0 MiB | 3.0 MiB | 3.0 MiB | 3.0 MiB | 4.7 MiB | – | 12.6 MiB | 12.6 MiB |
| lru | 15.4 MiB | 15.4 MiB | 12.0 MiB | 6.7 MiB | 12.5 MiB | – | 34.1 MiB | 34.1 MiB |
| lz77 | 94.2 MiB | 94.2 MiB | 94.2 MiB | 94.2 MiB | 137.1 MiB | – | 91.6 MiB | 91.6 MiB |
| mandelbrot | 2.9 MiB | 2.9 MiB | 2.9 MiB | 2.9 MiB | 4.6 MiB | – | 18.5 MiB | 18.5 MiB |
| matmul | 2.0 MiB | 2.0 MiB | 2.1 MiB | 2.1 MiB | 3.6 MiB | 2.1 MiB | 2.9 MiB | 2.9 MiB |
| mergesort | 46.8 MiB | 46.8 MiB | 46.8 MiB | 46.9 MiB | 49.2 MiB | 46.8 MiB | 81.6 MiB | 81.9 MiB |
| nbody | 976 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | – | 1.3 MiB | 1.3 MiB |
| nqueens (Roc) | 144.3 MiB | 144.3 MiB | 155.8 MiB | 144.0 MiB | 124.9 MiB | 217.4 MiB | 326.9 MiB | 326.9 MiB |
| pidigits | 1.2 MiB | 1.2 MiB | 1.3 MiB | 1.3 MiB | 2.9 MiB | – | 2.0 MiB | 2.0 MiB |
| pipeline | 960 KiB | 976 KiB | 1.1 MiB | 1.1 MiB | 2.8 MiB | 1.0 MiB | 1.4 MiB | 1.4 MiB |
| pqueue | 10.7 MiB | 10.7 MiB | 10.7 MiB | 10.1 MiB | 34.1 MiB | – | 17.3 MiB | 17.3 MiB |
| primes | 976 KiB | 960 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | 1.0 MiB | 1.3 MiB | 1.3 MiB |
| queens | 960 KiB | 960 KiB | 1.0 MiB | 1.0 MiB | 2.5 MiB | 1.0 MiB | 1.3 MiB | 1.3 MiB |
| quicksort (Roc) | 1.1 MiB | 1.1 MiB | 1.2 MiB | 1.2 MiB | 7.5 MiB | 1.5 MiB | 2.0 MiB | 2.0 MiB |
| raytracer | 976 KiB | 976 KiB | 1008 KiB | 1.0 MiB | 2.6 MiB | – | 1.3 MiB | 1.4 MiB |
| rbtree (Roc) | 129.8 MiB | 129.8 MiB | 129.8 MiB | 129.8 MiB | 466.0 MiB | 650.4 MiB | 259.7 MiB | 259.8 MiB |
| rbtree_ck (Roc) | 1160.3 MiB | 1160.3 MiB | 295.7 MiB | 1158.7 MiB | 525.4 MiB | 1003.9 MiB | 717.0 MiB | 717.0 MiB |
| rbtree_del (Roc) | 97.5 MiB | 97.5 MiB | 97.6 MiB | 97.6 MiB | 351.7 MiB | 490.5 MiB | 195.1 MiB | 195.1 MiB |
| revcomp | 325.7 MiB | 325.6 MiB | 374.9 MiB | 374.2 MiB | 365.2 MiB | – | 364.1 MiB | 318.3 MiB |
| sha256 | 9.0 MiB | 9.0 MiB | 9.0 MiB | 9.1 MiB | 11.1 MiB | – | 25.7 MiB | 25.7 MiB |
| sort_std | 54.5 MiB | 54.5 MiB | 69.8 MiB | 62.2 MiB | 62.0 MiB | – | 182.6 MiB | 181.6 MiB |
| spectralnorm | 1.0 MiB | 1.0 MiB | 1.0 MiB | 1.1 MiB | 2.8 MiB | – | 1.6 MiB | 1.6 MiB |
| strbuild | 227.7 MiB | 227.7 MiB | 228.2 MiB | 227.8 MiB | 366.8 MiB | – | 389.4 MiB | 389.4 MiB |
| sudoku | 960 KiB | 960 KiB | 1008 KiB | 1.0 MiB | 2.7 MiB | – | 1.5 MiB | 1.5 MiB |
| tokenizer | 166.3 MiB | 166.3 MiB | 166.8 MiB | 166.7 MiB | 583.8 MiB | – | 537.2 MiB | 536.1 MiB |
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
| astar, Buri only | 10.71 | 18.50 | 18.50 | 1 |
| astar, Buri dev only | 10.71 | 18.50 | 18.50 | 1 |
| astar, Roc only | 1.38 | 1.82 | 1.82 | 1 |
| base64 | 1.40 | 1.82 | 1.82 | 1 |
| base64, Buri only | 18.50 | 12.10 | 19.26 | 1 |
| base64, Buri dev only | 18.50 | 12.10 | 19.26 | 1 |
| base64, Roc only | 1.36 | 1.42 | 1.42 | 1 |
| bfs_grid | 1.40 | 1.68 | 1.68 | 1 |
| bfs_grid, Buri only | 16.17 | 23.28 | 26.44 | 1 |
| bfs_grid, Buri dev only | 16.17 | 23.28 | 26.44 | 1 |
| binarytrees | 1.48 | 1.95 | 1.95 | 2 |
| binarytrees, Buri only | 12.10 | 11.37 | 12.10 | 1 |
| binarytrees, Buri dev only | 12.10 | 11.37 | 12.10 | 1 |
| brainfuck | 1.49 | 1.84 | 1.84 | 2 |
| brainfuck, Buri only | 3.01 | 29.80 | 29.80 | 1 |
| brainfuck, Buri dev only | 3.01 | 29.80 | 29.80 | 1 |
| bytecode_vm | 1.39 | 1.73 | 1.73 | 1 |
| bytecode_vm, Buri only | 23.28 | 20.82 | 23.28 | 1 |
| bytecode_vm, Buri dev only | 23.28 | 20.82 | 23.28 | 1 |
| cfold | 1.36 | 2.94 | 3.02 | 5 |
| cfold, Buri only | 11.37 | 8.34 | 11.37 | 1 |
| cfold, Buri dev only | 11.37 | 8.34 | 11.37 | 1 |
| cfold, Roc only | 1.42 | 1.67 | 1.67 | 1 |
| concat | 1.49 | 1.49 | 1.49 | 1 |
| concat, Buri only | 36.51 | 36.51 | 36.51 | 1 |
| concat, Buri dev only | 36.51 | 36.51 | 36.51 | 1 |
| concat, Roc only | 1.43 | 1.43 | 1.43 | 1 |
| concat_int | 1.49 | 1.49 | 1.49 | 1 |
| concat_int, Buri only | 36.51 | 38.07 | 38.07 | 1 |
| concat_int, Buri dev only | 36.51 | 38.07 | 38.07 | 1 |
| concat_int, Roc only | 1.43 | 1.43 | 1.43 | 1 |
| crc32 | 1.49 | 1.74 | 1.74 | 1 |
| crc32, Buri only | 20.82 | 14.46 | 20.82 | 1 |
| crc32, Buri dev only | 20.82 | 14.46 | 20.82 | 1 |
| crc32, Roc only | 1.43 | 1.52 | 1.52 | 1 |
| csv | 1.29 | 1.40 | 1.40 | 1 |
| csv, Buri only | 14.46 | 50.38 | 50.38 | 1 |
| csv, Buri dev only | 14.46 | 50.38 | 50.38 | 1 |
| deriv | 1.28 | 1.49 | 1.49 | 2 |
| deriv, Buri only | 18.12 | 14.83 | 18.12 | 1 |
| deriv, Buri dev only | 18.12 | 14.83 | 18.12 | 1 |
| deriv, Roc only | 1.45 | 1.68 | 1.68 | 1 |
| dijkstra | 1.49 | 1.67 | 1.67 | 1 |
| dijkstra, Buri only | 8.34 | 11.11 | 11.11 | 1 |
| dijkstra, Buri dev only | 8.34 | 11.11 | 11.11 | 1 |
| dijkstra_shared | 11.11 | 13.24 | 13.89 | 1 |
| editdist | 1.42 | 1.78 | 1.78 | 1 |
| editdist, Buri only | 35.84 | 17.70 | 35.84 | 1 |
| editdist, Buri dev only | 35.84 | 17.70 | 35.84 | 1 |
| editdist, Roc only | 1.36 | 1.41 | 1.41 | 1 |
| fannkuch | 1.33 | 1.89 | 1.89 | 2 |
| fannkuch, Buri only | 13.24 | 47.43 | 50.27 | 1 |
| fannkuch, Buri dev only | 13.24 | 47.43 | 50.27 | 1 |
| fannkuch, Roc only | 1.41 | 1.61 | 1.61 | 1 |
| fasta | 1.42 | 1.96 | 1.96 | 1 |
| fasta, Buri only | 47.43 | 46.37 | 55.87 | 1 |
| fasta, Buri dev only | 47.43 | 46.37 | 55.87 | 1 |
| hashmap | 1.44 | 1.49 | 1.49 | 1 |
| hashmap, Buri only | 11.93 | 17.10 | 17.10 | 1 |
| hashmap, Buri dev only | 11.93 | 17.10 | 17.10 | 1 |
| json | 1.32 | 1.69 | 1.69 | 2 |
| json, Buri only | 13.77 | 10.15 | 13.77 | 1 |
| json, Buri dev only | 13.77 | 10.15 | 13.77 | 1 |
| knucleotide | 1.47 | 1.88 | 1.88 | 1 |
| knucleotide, Buri only | 10.15 | 8.33 | 10.15 | 1 |
| knucleotide, Buri dev only | 10.15 | 8.33 | 10.15 | 1 |
| life | 1.46 | 1.80 | 1.80 | 1 |
| life, Buri only | 5.61 | 23.62 | 23.62 | 1 |
| life, Buri dev only | 5.61 | 23.62 | 23.62 | 1 |
| lru | 1.48 | 2.44 | 2.44 | 5 |
| lru, Buri only | 23.62 | 23.63 | 23.84 | 1 |
| lru, Buri dev only | 23.62 | 23.63 | 23.84 | 1 |
| lz77 | 1.38 | 1.73 | 1.73 | 1 |
| lz77, Buri only | 8.33 | 18.87 | 18.87 | 1 |
| lz77, Buri dev only | 8.33 | 18.87 | 18.87 | 1 |
| mandelbrot | 1.49 | 1.70 | 1.70 | 3 |
| mandelbrot, Buri only | 15.30 | 12.69 | 15.30 | 1 |
| mandelbrot, Buri dev only | 15.30 | 12.69 | 15.30 | 1 |
| matmul | 1.42 | 1.42 | 1.42 | 1 |
| matmul, Buri only | 12.69 | 12.69 | 12.69 | 1 |
| matmul, Buri dev only | 12.69 | 12.69 | 12.69 | 1 |
| matmul, Roc only | 1.49 | 1.49 | 1.49 | 1 |
| mergesort | 1.42 | 1.76 | 1.76 | 1 |
| mergesort, Buri only | 46.37 | 35.77 | 46.37 | 1 |
| mergesort, Buri dev only | 46.37 | 35.77 | 46.37 | 1 |
| mergesort, Roc only | 1.49 | 1.49 | 1.49 | 1 |
| nbody | 1.49 | 1.82 | 1.82 | 1 |
| nbody, Buri only | 10.31 | 6.31 | 10.31 | 1 |
| nbody, Buri dev only | 10.31 | 6.31 | 10.31 | 1 |
| nqueens | 1.44 | 1.67 | 1.67 | 1 |
| nqueens, Buri only | 18.77 | 15.87 | 18.77 | 1 |
| nqueens, Buri dev only | 18.77 | 15.87 | 18.77 | 1 |
| pidigits | 1.32 | 1.62 | 1.62 | 1 |
| pidigits, Buri only | 5.80 | 4.91 | 5.80 | 1 |
| pidigits, Buri dev only | 5.80 | 4.91 | 5.80 | 1 |
| pipeline | 1.45 | 1.45 | 1.45 | 1 |
| pipeline, Buri only | 4.91 | 4.91 | 4.91 | 1 |
| pipeline, Buri dev only | 4.91 | 4.91 | 4.91 | 1 |
| pqueue | 1.45 | 1.65 | 1.65 | 1 |
| pqueue, Buri only | 15.75 | 13.11 | 15.75 | 1 |
| pqueue, Buri dev only | 15.75 | 13.11 | 15.75 | 1 |
| primes | 1.30 | 1.44 | 1.44 | 1 |
| primes, Buri only | 6.26 | 6.26 | 6.26 | 1 |
| primes, Buri dev only | 6.26 | 6.26 | 6.26 | 1 |
| queens | 1.44 | 1.44 | 1.44 | 1 |
| queens, Buri only | 6.26 | 6.00 | 6.26 | 1 |
| queens, Buri dev only | 6.26 | 6.00 | 6.26 | 1 |
| quicksort | 1.44 | 1.88 | 1.88 | 1 |
| quicksort, Buri only | 35.77 | 29.37 | 35.77 | 1 |
| quicksort, Buri dev only | 35.77 | 29.37 | 35.77 | 1 |
| raytracer | 1.34 | 1.48 | 1.48 | 1 |
| raytracer, Buri only | 5.18 | 4.07 | 5.18 | 1 |
| raytracer, Buri dev only | 5.18 | 4.07 | 5.18 | 1 |
| rbtree | 1.44 | 3.57 | 4.67 | 5 |
| rbtree, Buri only | 29.37 | 17.83 | 29.37 | 1 |
| rbtree, Buri dev only | 29.37 | 17.83 | 29.37 | 1 |
| rbtree_ck | 1.49 | 1.82 | 1.82 | 1 |
| rbtree_ck, Buri only | 17.83 | 15.78 | 17.83 | 1 |
| rbtree_ck, Buri dev only | 17.83 | 15.78 | 17.83 | 1 |
| rbtree_del | 1.47 | 2.64 | 3.71 | 5 |
| rbtree_del, Buri only | 15.78 | 13.47 | 15.78 | 1 |
| rbtree_del, Buri dev only | 15.78 | 13.47 | 15.78 | 1 |
| revcomp | 1.39 | 1.65 | 1.65 | 1 |
| revcomp, Buri only | 13.47 | 15.13 | 15.40 | 1 |
| revcomp, Buri dev only | 13.47 | 15.13 | 15.40 | 1 |
| sha256 | 1.40 | 1.72 | 1.72 | 1 |
| sha256, Buri only | 16.33 | 19.10 | 19.10 | 1 |
| sha256, Buri dev only | 16.33 | 19.10 | 19.10 | 1 |
| sort_std | 1.38 | 1.66 | 1.66 | 1 |
| sort_std, Buri only | 19.10 | 21.45 | 21.45 | 1 |
| sort_std, Buri dev only | 19.10 | 21.45 | 21.45 | 1 |
| spectralnorm | 1.44 | 1.57 | 1.57 | 1 |
| spectralnorm, Buri only | 3.29 | 3.24 | 3.29 | 1 |
| spectralnorm, Buri dev only | 3.29 | 3.24 | 3.29 | 1 |
| strbuild | 1.47 | 1.92 | 1.92 | 1 |
| strbuild, Buri only | 21.45 | 21.52 | 21.74 | 1 |
| strbuild, Buri dev only | 21.45 | 21.52 | 21.74 | 1 |
| sudoku | 1.31 | 1.50 | 1.50 | 1 |
| sudoku, Buri only | 3.22 | 3.28 | 3.30 | 1 |
| sudoku, Buri dev only | 3.22 | 3.28 | 3.30 | 1 |
| tokenizer | 1.49 | 1.60 | 1.60 | 1 |
| tokenizer, Buri only | 21.52 | 17.17 | 21.52 | 1 |
| tokenizer, Buri dev only | 21.52 | 17.17 | 21.52 | 1 |
| treap | 1.30 | 1.61 | 1.61 | 1 |
| treap, Buri only | 15.13 | 11.60 | 15.13 | 1 |
| treap, Buri dev only | 15.13 | 11.60 | 15.13 | 1 |
| tree_interp | 1.38 | 1.92 | 1.92 | 1 |
| tree_interp, Buri only | 36.94 | 42.35 | 45.39 | 1 |
| tree_interp, Buri dev only | 36.94 | 42.35 | 45.39 | 1 |
| trie | 1.37 | 1.42 | 1.42 | 1 |
| trie, Buri only | 17.17 | 16.68 | 17.17 | 1 |
| trie, Buri dev only | 17.17 | 16.68 | 17.17 | 1 |
| unionfind | 1.42 | 1.47 | 1.47 | 1 |
| unionfind, Buri only | 11.60 | 10.83 | 11.60 | 1 |
| unionfind, Buri dev only | 11.60 | 10.83 | 11.60 | 1 |
| wordcount | 1.47 | 1.55 | 1.55 | 1 |
| wordcount, Buri only | 2.70 | 2.97 | 3.06 | 1 |
| wordcount, Buri dev only | 2.70 | 2.97 | 3.06 | 1 |
