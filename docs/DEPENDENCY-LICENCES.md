# Dependency licence inventory (item 21, first slice)

Method: `cargo metadata --format-version 1 --offline` on this commit, then the declared `license` field of every package in the graph. It reads what each crate declares, not each crate's licence files, and it includes build and dev dependencies. A declared field can be wrong; this is an inventory, not an audit of every crate.

## Numbers

- 300 packages in the graph: 293 from crates.io, 7 workspace or vendored.
- No package declares GPL, AGPL, SSPL, or no licence at all.
- The only copyleft mention is `r-efi`'s `MIT OR Apache-2.0 OR LGPL-2.1-or-later`; Pawline takes it under MIT or Apache-2.0, like every dual-licensed crate here.

Declared licence expressions, most common first:

| crates | expression |
| --- | --- |
| 154 | MIT OR Apache-2.0 |
| 42 | MIT |
| 16 | MIT/Apache-2.0 |
| 14 | Apache-2.0 OR MIT |
| 12 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| 10 | Unlicense OR MIT |
| 8 | Apache-2.0 |
| 3 | Zlib |
| 3 | MIT OR Apache-2.0 OR Zlib |
| 3 | BSD-3-Clause |
| 2 | Zlib OR Apache-2.0 OR MIT |
| 2 | Unlicense/MIT |
| 2 | MIT OR Zlib OR Apache-2.0 |
| 2 | MIT OR Apache-2.0 OR LGPL-2.1-or-later |
| 2 | ISC |
| 2 | BSD-2-Clause OR Apache-2.0 OR MIT |
| 2 | Apache-2.0 OR MIT OR Zlib |
| 2 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| 1 | MIT / Apache-2.0 |
| 1 | CDLA-Permissive-2.0 |
| 1 | BlueOak-1.0.0 OR MIT OR Apache-2.0 |
| 1 | BSD-2-Clause |
| 1 | Apache-2.0/MIT |
| 1 | Apache-2.0 WITH LLVM-exception |
| 1 | Apache-2.0 OR ISC OR MIT |
| 1 | Apache-2.0 OR BSL-1.0 |
| 1 | Apache-2.0 AND ISC |
| 1 | Apache-2.0 / MIT |
| 1 | 0BSD OR MIT OR Apache-2.0 |
| 1 | (Apache-2.0 OR MIT) AND BSD-3-Clause |

## Workspace crates

| crate | licence |
| --- | --- |
| needle-core | MIT |
| needle-infer | MIT |
| pawline-core | Apache-2.0 |
| pawline-llama | Apache-2.0 |
| pawline-native | GPL-3.0-only |
| pawline-needle | Apache-2.0 |
| pawline-needle-native | GPL-3.0-only |

Pawline ships as GPL-3.0-only (`pawline-native`). Apache-2.0 parts inside a GPL-3.0 work are compatible, and the split is deliberate: the reusable core is Apache-2.0, the application is GPL-3.0-only.

## Not covered here

- Non-Rust components (the Liberation font, LLVM libc++, the cactus runtime, Needle3 weights) are recorded in `NOTICE`, not here.
- The network-request and file-operation reviews are in `docs/SECURITY-AUDIT.md`.
