//! The `reticle` command-line tool.
//!
//! A thin wrapper over the library: it reads files, calls one stage and
//! prints the result. Everything it does is reachable from Rust through the
//! `reticle` crate, which is the supported way to script the compiler; this
//! binary exists for the common one-shot operations.
//!
//! The library is sans-I/O, so this is the only place that touches the
//! filesystem. Argument parsing is hand-written (see [`args`]) because the
//! crate ships no dependencies.
//!
//! Exit codes: 0 on success, 1 when errors were reported or a check failed,
//! 2 on usage errors.

mod args;
mod cache_store;
mod datadir;
mod deb;
mod sha256;
mod zip;

// The `program` command needs the library's `program` feature, which
// `cli` deliberately does not turn on: it is the only feature with a
// dependency, and the stock binary stays dependency-free. Without it the
// command word is still recognised, and says what to build instead.
#[cfg(feature = "program")]
mod program;
#[cfg(feature = "program")]
mod program_ice40;
#[cfg(feature = "program")]
use program::program_cmd;

use datadir::fetch_cmd;

use std::path::Path;
use std::process::ExitCode;

use args::{ArgError, Args, Spec};

use reticle::diag::{Diagnostic, Diagnostics};
use reticle::ir::Design;
use reticle::ir::emit::{self, Format};
use reticle::source::{SourceId, SourceMap};

const USAGE: &str = "\
reticle: a VHDL / Verilog compiler

Usage: reticle <command> [options] [files...]

Commands:
  build    Resolve a project's IP dependencies and elaborate it
  search   Search an IP registry index
  add      Add an IP dependency to a project from a registry index
  check    Parse and check source files
  fmt      Format Verilog and VHDL source
  synth    Synthesise a design to a technology-independent netlist
  fpga     Synthesise and map for an FPGA, and export the place-and-route inputs
  asic     Map onto a Liberty standard-cell library and export for OpenROAD
  emit     Write a design out in another format
  sim      Simulate a design and print its output
  verify   Prove or refute a design's assertions
  timing   Report static timing and clock domain crossings
  lsp      Run the language server over standard input and output
  cache    Build incrementally against a cache of elaborated modules
  viewer   Write the design out as browsable HTML: schematics and reference
  program  Load a bitstream into an attached FPGA over JTAG
  fetch    Download the chip databases the FPGA flows read
  help     Show this message, or `reticle help <command>`
  version  Show the version

`synth`, `emit`, `sim` and `verify` take Verilog (.v, .sv), VHDL (.vhd,
.vhdl) or a design already in the `.rtl` IR text format. Sources of one
language elaborate together, so a testbench and the modules it
instantiates go on one command line.

Run `reticle help <command>` for a command's options.
";

const FMT_USAGE: &str = "Usage: reticle fmt [options] [files...]

Formats Verilog (.v, .sv) and VHDL (.vhd, .vhdl) source. With no option
the formatted text goes to stdout; a file is only rewritten with --write.

Options:
  --write    Rewrite each file in place
  --check    Report which files would change and exit 1 if any would
  --diff     Print a unified diff instead of the formatted text
  --width <n>    Line width to aim for (default 100)
  --indent <n>   Spaces per level, or `tab` (default 2)
";

const BUILD_USAGE: &str = "\
Usage: reticle build [options] [reticle.proj]

Reads a project manifest, resolves its IP dependencies, and elaborates
the project and everything it depends on into one design. Defaults to
`reticle.proj` in the current directory.

A dependency that names no `path` is looked up by name in the IP
libraries the manifest's `library` lines name, plus any --library given
here; a package may sit anywhere under a root.

Options:
  --library <dir>  Also search this IP library root; repeatable
  --output <file>  Write the elaborated design as .rtl
  --lock <file>    Write the resolved versions here (default reticle.lock)
  --no-lock        Do not write a lock file
  --locked         Fail if the lock file does not match, and do not write it
  --synth          Synthesise the elaborated design
  --report         Print what was resolved and elaborated
  --quiet          Suppress the summary line
";

const CACHE_USAGE: &str = "\
Usage: reticle cache [options] [files...]

Builds a design incrementally. Every module is keyed on the source text
that produced it, the options, and its dependencies' keys, so a re-run
after a small edit only re-elaborates what changed. Entries live one per
file under --dir and are plain text with a short header.

Editing a module invalidates it and its parents. Editing a file with
global declarations such as packages invalidates the whole build.

Options:
  --dir <d>       Cache directory (default .reticle-cache)
  --top <module>  Treat this module as the top
  --param <N=V>   Override a top-level parameter or generic; repeatable
  --output <f>    Write the resulting design here as .rtl
  --synth         Also synthesise, caching the netlists separately
  --lower-assertions
                  With --synth, retain combinational and clocked assertions
  --only-top      Build just the top module, not every module
  --max-size <n>  Evict least-recently-used entries past n bytes
  --stats         Print what hit and what missed, module by module
  --verify        Check every entry against its content and exit
  --list          List the entries and exit
  --clear         Remove every entry and exit
  --quiet         Suppress the summary line
";

const SEARCH_USAGE: &str = "\
Usage: reticle search --index <path> <query>

Searches an IP registry index by package name and description. The index
is either one file or a directory tree of files, as a crates.io-style
index is laid out.

Options:
  --index <path>  The index file or directory
";

const ADD_USAGE: &str = "\
Usage: reticle add --index <path> <package> [requirement]

Adds a dependency on <package> to the project manifest, choosing the
newest release the requirement allows (default: any). The manifest is
rewritten in place with its comments and layout kept.

Options:
  --index <path>    The index file or directory
  --project <file>  The project manifest (default reticle.proj)
  --dry-run         Print the rewritten manifest instead of saving it
";

const ASIC_USAGE: &str = "\
Usage: reticle asic --liberty <file.lib> [options] <design>...

Synthesises, maps onto the standard cells of a Liberty library, and
reports area and the critical path.

Options:
  --liberty <file>  The Liberty library to map onto; required
  --top <module>    Treat this module as the top
  --param <N=V>     Override a top-level parameter or generic; repeatable
  --define <N[=V]>  Define a Verilog macro in every file; repeatable
  --sv              Read .v files as SystemVerilog, as `iverilog -g2005-sv` does
  --include-dir <d>
                    Search here for `include files; repeatable
  --output <file>   Write the mapped netlist as .rtl
  --verilog <file>  Write the mapped netlist as structural Verilog
  --quiet           Suppress the summary line
";

const CHECK_USAGE: &str = "\
Usage: reticle check [files...]

Parses each file and reports diagnostics. `.rtl` files are additionally
validated against the IR's structural rules.

Options:
  --param <N=V>  Override a top-level parameter or generic; repeatable
  --define <N[=V]>
                 Define a Verilog macro in every file; repeatable
  --sv           Read .v files as SystemVerilog, as `iverilog -g2005-sv` does
  --include-dir <d>
                 Search here for `include files; repeatable
  --quiet   Print diagnostics only, no summary line
";

const FPGA_USAGE: &str = "\
Usage: reticle fpga [options] <design.v|design.rtl>...

Runs the whole target flow: generic synthesis, then block-RAM, DSP,
carry, IO and clock-buffer mapping, then LUT covering, then a rewrite to
the device's own primitives. Writes the netlist and constraints that
nextpnr reads.

Options:
  --device <name>    Target device; required (see --list-devices)
  --list-devices     List the built-in devices and exit
  --constraints <f>  Read pin and placement constraints from an .rcf file, or
                     from a Vivado .xdc: what the flow cannot honour of one is
                     a warning that names it, or an error where going on could
                     make a wrong bitstream (docs/fpga.md); repeatable, an
                     earlier file winning where two disagree
  --top <module>     Treat this module as the top
  --param <N=V>      Override a top-level parameter or generic; repeatable
  --define <N[=V]>   Define a Verilog macro in every file; repeatable
  --sv               Read .v files as SystemVerilog, as `iverilog -g2005-sv` does
  --include-dir <d>  Search here for `include files; repeatable
  --output-dir <d>   Write <top>.json and the constraints here (default: .);
                     on the 7 series, <top>.v, .xdc and .tcl. A run refuses
                     to write over any file it read, a source <top>.v included
  --netlist <file>   Also write the mapped design in the .rtl text format
  --verify           Check LUT mapping against its input logic (slow).
                     Primitive inference and physical implementation are
                     outside this check.
  --report           Print the mapping report to stderr
  --place-seed <n>   The seed of the anneal's random choices, read only
                     under `--place-refine anneal` or `both`. Placements of
                     one design under different seeds differ, and on a
                     large design so does what they make of its timing.
                     Every family's default, `sweep`, reads none, nor do
                     `descend` and `wander`.
  --route-attempts <n>
                     7 series: how many placements to try when a route does
                     not converge, each with the next seed (default 2), and
                     annealed (`both`) where the first placement read no
                     seed.
                     A placement the router cannot finish costs a build its
                     time rather than its bitstream.
  --route-passes <n> 7 series: the most rip-up and reroute passes before a
                     route is given up (default 100)
  --wide-muxes <on|off>
                     7 series: map a choice between two lookup tables onto
                     the slice's `MUXF7` and `MUXF8` (the default, `on`), when
                     that leaves fewer tables than mapping without them; one
                     that saves nothing maps exactly as with `off`.
  --regional-clocks <auto|on>
                     7 series: which `BUFR`s and `BUFMRCE`s get a site of their
                     own, as Vivado gives them. `auto` (the default) leaves one
                     that does not divide and is always enabled on a global
                     buffer, as it has always been built, and `on` gives all a site.
  --memories <vivado|legacy>
                     7 series: map memories as Vivado 2026.1 does (the
                     default): block RAM from 1024 bits, by its rule, a
                     `RAMB36E1` where it takes one, each block's pins, ties
                     and mode bits as it writes them, and below that every
                     distributed RAM shape it uses, with each named cell
                     kept as that cell. `legacy` is the mapping before, one
                     `RAM64X1D` shape on the slice's `WE` pin, `RAMB18E1`
                     alone and block RAM from 256 bits, which a build
                     measured on a board keeps.
  --route-throughs <empty|all|off>
                     7 series: let a flip-flop take its data through a lookup
                     table, as Vivado does once the slice's bypass inputs are
                     taken, so that a slice holds eight flip-flops rather than
                     four: through a table nothing else holds (`empty`), or
                     beside a table's own function of four inputs or fewer
                     too (`all`, the default, as Vivado also does). `off` is
                     the slice before, which a build measured on a board
                     keeps.
  --synthesis <vivado|legacy>
                     7 series: synthesise as Vivado 2026.1 does (the default):
                     subtractions, orderings (`<`, `>=`) and equalities on the
                     carry chain from Vivado's widths, a register's hold seen
                     through the net it is behind, and a `case` as a tree of
                     multiplexers. `legacy` is the netlist before, which a
                     build measured on a board keeps.
  --delay-model <vivado|legacy>
                     7 series: the delays a timing-driven build places, routes
                     and reports with. `vivado` (the default) is fitted to
                     Vivado 2026.1's timer, wire class by wire class and cell
                     arc by cell arc, at speed grades 1, 2 and 3, and times at
                     the grade --speed-grade or the device names; `legacy` is
                     prjxray's pip delays and the cell figures from before,
                     which every build measured on a board was made with, and
                     has no grade.
  --speed-grade <1|2|2L|3>
                     7 series: the part's speed grade, in place of the one the
                     device declares (--list-devices; the XC7A35T's are 1, the
                     XC7A100T's 3 in FTG256 and 2 in FGG484). The fitted delay
                     model times at it, and a Vivado script or part name
                     written for the build names it. 2L times as 2 does, as
                     Vivado has it; Vivado's -1L of these dies is an
                     industrial part of another name, which times as 1. The
                     temperature range is not a grade: a -2I is a 2.
  --pair-tables <related|shared|all|needed>
                     7 series: which lookup tables share a site as a
                     `LUT6_2`, beyond a carry lane's own two. `related`
                     (the default) requires at least two common inputs.
                     `shared` requires one. Under the fitted delay model
                     both spare the longest chains and stop once the tables
                     fit in three quarters of the sites. `all` pairs any
                     two that fit. `needed` does the same until the tables
                     fit in three quarters of the region's sites.
  --place-effort <n> How hard the annealer works: it tries n * cells^(4/3)
                     moves per temperature. The default is 10, which is
                     the high-quality setting of the schedule this uses
                     (VPR's), and most of what a large design's build time
                     is. 1 is VPR's own default and about ten times
                     quicker; docs/fpga-trellis.md has what the
                     wirelength does at each. For iterating on hardware,
                     not for the bitstream you keep.
  --place-round-effort <n>
                     The timing rounds' --place-effort, where it is to
                     differ from the wirelength stage's. The rounds are most
                     of a timed placement's time: on the 7 series, 1 places
                     about a third quicker and routes a little later (see
                     docs/fpga-placement.md, 'An estimate that bends').
  --place-rounds <last|best|focus>
                     On a timing-driven build: which of the placement's timing
                     rounds it ends on, the last (the default) or the one
                     whose estimate was the earliest. With focus, run three
                     extra rounds on the most critical connections and
                     keep the best estimate across all timing rounds.
  --vivado-placement <f.tcl>
                     With --bitstream on the 7 series, write this implementation
                     for Vivado to load with no synthesis: <f>.tcl places and
                     fixes every cell, <f>.v is the netlist, <f>.xdc the
                     constraints and <f>.routes.tcl every route.
                     tools/vivado-parity/run_placed.tcl runs them.
  --srl-min <n>      How many flip-flops in a chain make a shift register on a
                     family with one: 3 by default, as Vivado has it. 0 leaves
                     every flip-flop, copies included, as mapped: the netlist a
                     7-series design got before shift registers
  --routed-netlist <f>
                     With --bitstream on the 7 series, write the design the
                     bitstream is made from as structural Verilog: lookup
                     tables paired and their inputs where the router put
                     them. For simulating what the part is given.
  --timing-endpoints <f>
                     With --bitstream, on a build with a clock's period,
                     timing-driven or not, write every
                     endpoint the routed estimate puts late to this file,
                     latest first, each with the path to it: every pin, its
                     arrival and its tile, and for the five latest the wires
                     of every connection; then every connection out of an
                     IO tile's register with its tiles and delay, each
                     clock's spread of arrival, a rough hold check, and
                     each clock's route to the flip-flop it reaches last.
                     Every endpoint is listed too, on time or late, and
                     each pad a `set_output_delay` holds with what its
                     arrival is made of (docs/timing.md, 'Output delays').
                     UltraScale+ (with --bitstream, timing-driven or not):
                     the 200 latest endpoints by the router's model, each
                     with its path, pins, arrivals and tiles; no clocks, no
                     hold, and the unit is the model's.
  --place-schedule   Print the annealing schedule as it ran, one line per
                     temperature: the move window, the moves tried and
                     accepted, and the wirelength at the end of the step.
                     This is how to see whether the acceptance rate is
                     being held where the schedule aims it.
  --place-fixed-cooling <f>
                     Cool by a fixed factor every temperature instead of
                     by the acceptance rate. For comparing the adaptive
                     schedule with the one it replaced, which used 0.9.
  --place-wide-moves Let a move send a cell to any site of its kind on the
                     die, instead of to one inside the range limit. The
                     old behaviour, kept so the difference can be measured
                     rather than argued about.
  --place-hot-start  Start the anneal at 20x the spread of the sampled
                     cost changes, hot enough to accept almost anything,
                     instead of at the temperature that accepts the
                     target fraction. The old behaviour, and on a
                     placement that an analytic solve has already made
                     good it throws that work away.
  --place-start-window <n>
                     The move window the anneal starts with, in tiles; 0
                     is the whole die. The default is 1: the analytic
                     solve has already placed every cell roughly, and a
                     die-wide move undoes that. The limiter widens it
                     again if the acceptance rate asks. It starts no
                     narrower than legalisation moved a cell on average,
                     and under the ECP5's default refinement no narrower
                     than it moved the block RAMs and multipliers.
  --place-start-acceptance <r>
                     Start at the temperature that would accept this
                     fraction of sampled moves. The default is 0.44, the
                     same rate the move window aims to hold.
  --place-global <auto|always>
                     Which designs the global placement (SimPL's rounds of
                     solving and spreading) places: `auto` a design dense
                     enough to need it, `always` every one (the default on
                     the 7 series, the ECP5, the iCE40 and Gowin; `auto`
                     is the default only where no family names one).
  --place-refine <sweep|anneal|both|descend|wander>
                     What improves the legalised placement: the anneal's
                     schedule with every choice made in a fixed order and
                     no random number, then `wander`'s passes (`sweep`, the
                     default of every family with a bitstream flow: the 7
                     series, the ECP5, the iCE40 and Gowin, the last three
                     without the passes, see `--place-wander`); the seeded
                     anneal (`anneal`, the default before December 2026,
                     with `--place-global auto`); a greedy descent over
                     every site near each cell (`descend`); passes that take
                     each cell's first move under a falling threshold and
                     then the descent (`wander`); or the anneal and then
                     those (`both`). Only `anneal` and `both` read
                     `--place-seed`.
  --place-reach <n>  The window, in tiles each way, the descent offers a
                     cell (default 6).
  --place-displace <on|off>
                     Whether, before the timing rounds, a macro (a carry
                     chain, a table and the flip-flop it feeds) may move
                     onto sites single cells hold, moving them onto the
                     sites it leaves, as a single cell swaps with the one in
                     its way. On under the 7 series' default refinement,
                     off otherwise.
  --place-wander <on|off>
                     Whether `sweep` and `both` make `wander`'s threshold
                     passes between their anneal and their descent. On by
                     default and under a refinement named by
                     `--place-refine`; off under the ECP5's and the
                     iCE40's default refinement.
  --place-walks <n>  How many placements to refine from the legalised one,
                     keeping the one whose timing estimate is the earliest
                     (or, untimed, whose wirelength is the least): each
                     `sweep` walk draws its choices from its own fixed
                     sequence, each `anneal` from the next seed. 1 by
                     default; each costs a placement's time.
  --timing           Print how long each stage of the flow took, to
                     stderr. Wall-clock numbers, so they belong in a
                     report and never in a test.
  --quiet            Suppress the summary line

Writing a bitstream, from a real chip database (Xilinx 7 series, Gowin
GW2A, Lattice ECP5 and iCE40):
  --chipdb <dir>     The database: Project X-Ray's (f4pga/prjxray-db) for
                     the 7 series, also read from RETICLE_CHIPDB; Project
                     Apicula's for Gowin, also read from RETICLE_GOWINDB;
                     Project Trellis' (YosysHQ/prjtrellis-db) for the
                     ECP5; Project IceStorm's (the directory holding
                     chipdb-5k.txt and the other dice, also
                     RETICLE_ICESTORMDB) for the iCE40. Without either, the copy in ~/.cache/reticle is
                     used, and downloaded there first if it is missing
                     (see `reticle help fetch`).
  --offline          Never download the database; fail if it is missing.
                     RETICLE_OFFLINE=1 does the same.
  --bitstream <file> Place and route with Reticle's own tools and write a
                     7-series .bit, a Gowin .fs, an ECP5 .bit or an iCE40
                     .bin (an .asc when the name ends in .asc) here. On
                     an iCE40UP5K board a serial echo has been seen
                     working (testdata/fpga/ice40up, docs/fpga-icestorm.md).
                     Three designs written this way have been watched
                     working on a board: two on a Basys 3
                     (examples/basys3: a lookup table, and a clocked
                     counter) and one on a Tang Primer 20K
                     (examples/primer20k: a lookup table). On a Cynthion
                     a design that lights six LEDs has been watched, and a
                     routed one (button_led.v) and a clocked counter
                     (clock_blink.v) have been accepted but not yet looked
                     at. On the 7 series a carry chain places and routes
                     (examples/basys3/blink_carry.v) but has not been on a
                     board; on Gowin nothing clocked routes yet. See
                     docs/fpga-xray.md,
                     docs/fpga-gowin.md and docs/fpga-trellis.md. For
                     Gowin this is the only output: there is no nextpnr
                     export.
  --decode <file>    7 series: read a .bit from any tool, and print each
                     feature it sets as `<tile> <feature>` and each bit the
                     database has no name for as `? <tile> <frame>_<bit>`.
                     A frame's ECC is not one of those: its bits are counted,
                     and a frame whose ECC is wrong is a line of its own, as
                     `! <frame> ecc <found> wants <wanted>`. Takes no design.
  --bitstream-option <NAME=VALUE>
                     7 series, with --bitstream: a property of Vivado's
                     write_bitstream, by its own name, such as
                     BITSTREAM.GENERAL.COMPRESS=TRUE or
                     BITSTREAM.CONFIG.CONFIGRATE=33. May be repeated.
                     docs/fpga-vivado-parity.md lists which are done, and an
                     option that is not done is refused rather than ignored.
  --bin-file         7 series, with --bitstream: also write <stem>.bin, the
                     stream without the .bit's header.
  --raw-bitfile      7 series, with --bitstream: also write <stem>.rbt, the
                     stream as a line of ones and zeros per word.
  --logic-location-file
                     7 series, with --bitstream: also write <stem>.ll, where
                     each slice flip-flop and RAMB18E1 bit reads back.
  --region <box>     7 series: which tiles of the fabric to load, as
                     x0,y0,x1,y1 in the database's grid coordinates. The
                     default is a box around the constrained pins, grown
                     until the design fills at most three quarters of its
                     slices, up to the whole die. A box given here is
                     taken as it is and never grown.
  --max-pips <n>     7 series: the most interconnect pips the loader will
                     build before refusing (default 200000000). The whole
                     XC7A50T die is 44 million, about 2 GiB at peak; the
                     whole XC7A100T is 77 million.

Writing a bitstream for the ZCU104 (xczu7ev-ffvc1156):
  A design's ports are the processor's, not the package's: bind inputs to
  EMIO_O0..EMIO_O95 (EMIO GPIO outputs, which Linux drives as gpio594 and
  up), outputs to EMIO_I0..EMIO_I95 (which Linux reads), and a clock to
  PL_CLK0. The databases are `reticle fetch prjuray-db prjuray-db-2020`.
  --bitstream <file> Write the .bit here and the .bin the Linux FPGA
                     manager loads beside it. The design lands beside the
                     processor and every processor input it does not use
                     is tied as Vivado ties it. A 32-bit counter written
                     this way has run on a ZCU104 at 100 MHz; see
                     docs/fpga-uray.md.
  --borrow-clock <base.bit>
                     Required. The PYNQ base overlay's own base.bit, whose
                     clock network carries PL_CLK0 into the fabric:
                     Reticle cannot yet build this die's processor clock
                     buffers and borrows that network, verbatim, without
                     its leaves.
  --east <n>         How far east the fabric reaches, as an interconnect
                     column: 31 (the default, 11 520 lookup tables) up to
                     36 (26 880), for a design that does not fit. A wider
                     fabric takes longer to load and route.
  --timing-driven    Place and route for time. 7 series: weigh each
                     signal's wirelength by its estimated criticality in
                     its clock's domain, for a few rounds after the
                     wirelength placement, print what each round
                     estimated, and route each connection by its delay's
                     criticality. This is the default for a 7-series design
                     with a clock's period (a create_clock, or a PLL or
                     MMCM the flow derives one through); the flag still
                     drives a design with none. iCE40: the default
                     whenever the timing file is there, a period or not.
                     UltraScale+: only with this flag. On the
                     UltraScale+ it weighs each connection's delay against
                     congestion and runs at least four routing passes;
                     docs/fpga-uray.md says what it did on the part. The
                     delays are a model, not a measurement, everywhere.
  --no-timing-driven Place and route for wirelength and congestion alone,
                     as a build without --timing-driven was before
                     December 2026: on the 7 series and the iCE40 up to
                     about four times quicker on the designs measured, for
                     iterating, and a design with a fast clock may then
                     miss it on the part. A build with a
                     clock's period is still timed after routing, and a
                     clock that misses its period is warning F0410
                     (docs/fpga.md, 'Timing after routing'). A no-op where
                     the build is not timing-driven anyway.
  --pins-at-entry    UltraScale+: place and route logic the processor
                     connects to beside where its wires enter the fabric,
                     not at the processor's tile. Builds much faster. A
                     large AXI slave built so once hung the board; the
                     cause was the clock region of rows 249-309, which
                     the flow now corrects for: docs/fpga-uray.md.
";

const SYNTH_USAGE: &str = "\
Usage: reticle synth [options] <design.rtl>

Lowers processes to cells, infers flip-flops, latches and memories, then
optimises. Writes the resulting netlist in the `.rtl` format.

Options:
  --output <file>     Write the netlist here (default: stdout)
  --top <module>      Treat this module as the top
  --param <N=V>       Override a top-level parameter or generic; repeatable
  --define <N[=V]>    Define a Verilog macro in every file; repeatable
  --sv                Read .v files as SystemVerilog, as `iverilog -g2005-sv` does
  --include-dir <d>   Search here for `include files; repeatable
  --fsm <encoding>    auto, binary, one-hot, gray or none
  --max-iterations <n>  Optimisation-loop cap (default 8)
  --lut <k>           Also map the logic onto k-input lookup tables (2..8)
  --gates             Also map the logic onto the generic gate library
  --lower-assertions  Turn combinational or clocked assertions into
                      guarded formal_assert nets
  --verify            Compare optimised and minimally lowered netlists.
                      With --lut or --gates, also check the mapping (slow).
  --independent-init-x
                      With --verify, choose initial X bits independently
                      for matching registers and memory words
  --report            Print the pass log and cell counts to stderr
  --quiet             Suppress the summary line
";

const EMIT_USAGE: &str = "\
Usage: reticle emit [options] <design.rtl>

Options:
  --format <fmt>   verilog, vhdl, json, blif or edif (default verilog)
  --output <file>  Write here (default: stdout)
  --param <N=V>    Override a top-level parameter or generic; repeatable
  --define <N[=V]>
                   Define a Verilog macro in every file; repeatable
  --sv             Read .v files as SystemVerilog, as `iverilog -g2005-sv` does
  --include-dir <d>
                   Search here for `include files; repeatable
";

const SIM_USAGE: &str = "\
Usage: reticle sim [options] <design.rtl>

Runs the design until $finish, until no events remain, or until the time
limit. Text from $display and report statements goes to stdout.

Options:
  --top <module>   Instantiate this module as the root
  --param <N=V>    Override a top-level parameter or generic; repeatable
  --define <N[=V]>
                   Define a Verilog macro in every file; repeatable
  --sv             Read .v files as SystemVerilog, as `iverilog -g2005-sv` does
  --include-dir <d>
                   Search here for `include files; repeatable
  --device <name>  Give the cells this device's family has a model of to a
                   design that names them: for a 7-series part, its slice
                   cells and its hard blocks (block RAM, DSP, IO logic and
                   buffers, clock buffers and managers)
  --until <ticks>  Stop at this time (in the design's precision)
  --seed <n>       Seed for $random and $urandom (default 0)
  --vcd <file>     Write a VCD waveform here
  --fst <file>     Write a GTKWave FST waveform here
  --assert <expr>  Add a concurrent assertion; repeatable via a file with
                   --assert-file
  --assert-file <f>  Read one assertion per non-empty, non-# line
  --coverage <file>  Write a coverage report here (.info writes LCOV)
  --interactive    Read commands from standard input instead of running
                   to the end: run, step, break, force, print, watch, ...
                   (type `help` at the prompt)
  --quiet          Suppress the summary line
";

const TIMING_USAGE: &str = "\
Usage: reticle timing [options] <design.v|design.vhd|design.rtl>...

Reports setup and hold slack over the synthesised netlist, and the clock
domain crossings it can find. The design is synthesised first unless it
is already a netlist.

Options:
  --constraints <f>  Read create_clock and path exceptions from an .rcf file
  --period <ns>      Period for a clock no constraint names (default 10)
  --top <module>     Analyse this module
  --param <N=V>      Override a top-level parameter or generic; repeatable
  --define <N[=V]>   Define a Verilog macro in every file; repeatable
  --sv               Read .v files as SystemVerilog, as `iverilog -g2005-sv` does
  --include-dir <d>  Search here for `include files; repeatable
  --paths <n>        Worst paths to report (default 10)
  --hold             Report hold instead of setup
  --cdc              Report clock domain crossings instead of timing
  --summary          Print only the per-clock summary
  --device <name>    Use the FPGA delay placeholders for this device family
";

const VIEWER_USAGE: &str = "\
Usage: reticle viewer [options] <design.v|design.vhd|design.rtl>...

Renders the design as a small static site: an index, a schematic page
per module and a reference page per module. Every page is
self-contained — no scripts, fonts or images are fetched — so it opens
from file:// and can be attached to a bug report.

The schematic is drawn from the cell form, so run it on a netlist, or
pass --synth to synthesise first; a module still in process form is
drawn one box per process instead.

Options:
  --output-dir <d>   Write the pages here (default: viewer)
  --top <module>     Treat this module as the top
  --param <N=V>      Override a top-level parameter or generic; repeatable
  --define <N[=V]>   Define a Verilog macro in every file; repeatable
  --sv               Read .v files as SystemVerilog, as `iverilog -g2005-sv` does
  --include-dir <d>  Search here for `include files; repeatable
  --module <names>   Render only these modules (comma separated)
  --title <text>     Heading of the index page
  --synth            Synthesise first, so the schematic shows cells
  --max-nodes <n>    Skip a schematic with more boxes than this (default 1500)
  --no-schematic     Skip the schematic pages
  --no-doc           Skip the reference pages
  --no-source        Skip the source listings
  --quiet            Suppress the summary line
";

const LSP_USAGE: &str = "\
Usage: reticle lsp

Runs the Verilog and VHDL language server, speaking the Language Server
Protocol over standard input and output. An editor starts it; it is not
meant to be typed at. It takes no options.
";

const VERIFY_USAGE: &str = "\
Usage: reticle verify [options] <files...>

Bounded model checking followed by k-induction over the nets marked with
the `formal_assert`, `formal_assume` and `formal_cover` attributes. A
module with instances is checked with them inlined.

Options:
  --top <module>   Check this module (default: the design's top)
  --param <N=V>    Override a top-level parameter or generic; repeatable
  --define <N[=V]>
                   Define a Verilog macro in every file; repeatable
  --sv             Read .v files as SystemVerilog, as `iverilog -g2005-sv` does
  --include-dir <d>
                   Search here for `include files; repeatable
  --depth <n>      Bounded-check depth (default 20)
  --max-k <n>      Largest induction depth to try (default 10)
  --init <mode>    reset, zero or free (default reset)
  --lower-assertions
                   Lower processes and check supported source assertions
  --require-asserts
                   Fail if there are no assertions after inlining
  --expect-asserts <n>
                   Fail unless exactly n assertions are checked
  --trace <file>   Write the counter-example as VCD here
";

const PROGRAM_USAGE: &str = "\
Usage: reticle program [options] <design.bit|design.fs>
       reticle program --ice40 [options] <design.bin>

Loads a bitstream into an attached FPGA over JTAG, through an FTDI
FT2232 adapter: a Xilinx 7-series .bit (a Digilent Basys 3 has one on
board), or a Gowin GW2A .fs (so does a Sipeed Tang Primer 20K dock).

The part's IDCODE is read and checked first, and nothing is written if it
does not match the one the file names. Only the volatile configuration
memory is written: a power cycle undoes it. It does not program a JTAG
part's flash and cannot; the one flash it writes is an iCE40 board's, with
--ice40 --write-flash, below.

A Great Scott Gadgets Cynthion is reached too, over its Apollo debug
microcontroller rather than an FTDI part, and it takes `--probe` or a
Lattice ECP5 .bit. Which transport a serial number belongs to is worked
out before anything is opened, so a cable and a Cynthion can be attached
at once, and a file for the wrong one of them is refused before the board
is touched. Two vendors spell a bitstream `.bit`, so which it is is
decided by the bytes rather than by the extension.

An ECP5 .bit over an FTDI cable is refused: the configuration sequence is
transport-neutral but that pairing has never been run on a part.

Options:
  --device <serial>  Pick one adapter by serial number, when several are
                     attached; `--list` shows them and says what each one
                     is. A Cynthion answers to the board's flash UID in
                     gateware mode and to the microcontroller's own serial
                     number as a debugger; either selects it
  --clock <hz>       TCK frequency (default 1000000, maximum 30000000).
                     Does not apply to a Cynthion: Apollo owns the TAP
  --expect <idcode>  The IDCODE the part must answer, in hex (default:
                     for a .fs or an ECP5 .bit the one it names, for a
                     Xilinx .bit 0362d093, the XC7A35T on a Basys 3)
  --list             List attached adapters and exit
  --probe            Read IDCODE and, for a Xilinx, Gowin or Lattice
                     part, its status register, and stop without writing
                     anything
  --readback <far,frames>
                     Xilinx only: read `frames` configuration frames back
                     from frame address `far` (hex) and print them, one
                     frame per line as 101 hex words. Writes no frame
  --capture          With --readback: GCAPTURE first, so every flip-flop's
                     present value is read back in its INIT bit
  --quiet            Do not report progress

iCE40 (an FT2232H on the SPI bus the FPGA shares with its configuration
flash, wired as iceprog expects):
  --ice40 <design.bin>
                     Load the FPGA's configuration memory; the flash is
                     not written, and a power cycle brings its image back
  --ice40 --probe    Identify the flash (holding the FPGA in reset), then
                     boot the FPGA from it again
  --ice40 --read-flash <file>
                     Read the flash into a file (all of it, or --offset
                     and --length) and print its SHA-256
  --ice40 --write-flash <design.bin>
                     Write the flash at --offset (default 0), erasing only
                     the 4 KiB sectors that change, read it back and
                     compare, then boot the FPGA from it. --raw allows a
                     file that is not a bitstream, to restore a backup
  --warm-boot <b.bin>[,<c.bin>[,<d.bin>]]
                     With --write-flash, lay the images out for warm boot
                     as IceStorm's icemulti does: five headers, then
                     <design.bin> as image 0 (the one the FPGA boots at
                     power-on) and these as images 1 to 3, which an
                     SB_WARMBOOT with S1 S0 = 1..3 loads
  --ice40 --boot     Reset the FPGA so it configures itself from the flash
  --clock <hz>       With --ice40, the SPI clock (default 6000000)
  --sram-via <flash-output|host-output>
                     Which FT2232H pin carries a configuration-memory load
                     to the FPGA's SPI_SI: ADBUS2 (default; right for a
                     board wired for flash programming) or ADBUS1 (iceprog
                     -S, for a board with its jumpers moved)

Needs the `program` feature, which is off by default because it is the
only one with a dependency. Build it with:
  cargo build --features cli,program
";

const FETCH_USAGE: &str = "\
Usage: reticle fetch [options] [database...]

Downloads chip databases into the per-user cache, where `reticle fpga`
and the test suite find them without being told. With no database named,
lists each one and where it is. A database already present is left alone.

`reticle fpga` fetches what it needs by itself; this is for fetching
ahead of time, before going offline, or for a script.

Databases:
  prjxray-db       Project X-Ray's Xilinx 7-series database, Artix-7 parts (151 MB)
  apicula          Project Apicula's Gowin databases (a 4 MB download)
  prjtrellis-db    Project Trellis' Lattice ECP5 database, LFE5U-12F part (6 MB)
  prjuray-db       Project U-Ray's Xilinx UltraScale+ database, ZU7EV die (47 MB)
  prjuray-db-2020  Project U-Ray's 2020 tile types and ZU3EG wiring (104 MB)
  icestorm         Project IceStorm's iCE40 database, every die (an 8 MB
                   download, 112 MB unpacked; unpacking it needs the
                   `icestorm` feature)
  all              All of them

Each is pinned to one upstream version and checked file by file against
SHA-256 digests built into reticle. The download is done by `curl`.
The cache is $XDG_CACHE_HOME/reticle, or ~/.cache/reticle without it.

Options:
  --path     Print only each database's directory, for a script:
               export RETICLE_CHIPDB=$(reticle fetch --path prjxray-db)
  --offline  Do not download; fail if a named database is missing.
             RETICLE_OFFLINE=1 does the same.
";

fn main() -> ExitCode {
    process_started();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = argv.first().map(String::as_str) else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    let rest = &argv[1..];
    match command {
        "help" | "-h" | "--help" => {
            print!("{}", help_text(rest.first().map(String::as_str)));
            ExitCode::SUCCESS
        }
        "version" | "-V" | "--version" => {
            println!("reticle {}", reticle::VERSION);
            ExitCode::SUCCESS
        }
        "build" => run(build, rest, BUILD_USAGE),
        "search" => run(search, rest, SEARCH_USAGE),
        "add" => run(add, rest, ADD_USAGE),
        "asic" => run(asic, rest, ASIC_USAGE),
        "check" => run(check, rest, CHECK_USAGE),
        "fmt" => run(fmt, rest, FMT_USAGE),
        "synth" => run(synth, rest, SYNTH_USAGE),
        "fpga" => run(fpga, rest, FPGA_USAGE),
        "emit" => run(emit_cmd, rest, EMIT_USAGE),
        "sim" => run(sim, rest, SIM_USAGE),
        "verify" => run(verify, rest, VERIFY_USAGE),
        "timing" => run(timing, rest, TIMING_USAGE),
        "lsp" => run(lsp, rest, LSP_USAGE),
        "cache" => run(cache_cmd, rest, CACHE_USAGE),
        "viewer" => run(viewer, rest, VIEWER_USAGE),
        "program" => run(program_cmd, rest, PROGRAM_USAGE),
        "fetch" => run(fetch_cmd, rest, FETCH_USAGE),
        other => {
            eprintln!("error: unknown command `{other}`\n");
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// `program` without the feature that implements it. The command is
/// still recognised so the message can say what to do, rather than
/// "unknown command" for something the usage text lists.
#[cfg(not(feature = "program"))]
fn program_cmd(_args: &Args) -> Result<Outcome, ArgError> {
    eprintln!(
        "error: this build cannot talk to a board: the `program` feature is off.\n\
         This optional feature enables USB access through `rawusb`.\n\
         Rebuild with `cargo build --features cli,program`."
    );
    Ok(Outcome::Failed)
}

/// The help text for one command, or the overview.
fn help_text(command: Option<&str>) -> &'static str {
    match command {
        Some("build") => BUILD_USAGE,
        Some("search") => SEARCH_USAGE,
        Some("add") => ADD_USAGE,
        Some("asic") => ASIC_USAGE,
        Some("check") => CHECK_USAGE,
        Some("fmt") => FMT_USAGE,
        Some("synth") => SYNTH_USAGE,
        Some("fpga") => FPGA_USAGE,
        Some("emit") => EMIT_USAGE,
        Some("sim") => SIM_USAGE,
        Some("verify") => VERIFY_USAGE,
        Some("timing") => TIMING_USAGE,
        Some("lsp") => LSP_USAGE,
        Some("cache") => CACHE_USAGE,
        Some("viewer") => VIEWER_USAGE,
        Some("program") => PROGRAM_USAGE,
        Some("fetch") => FETCH_USAGE,
        _ => USAGE,
    }
}

/// What a command reports back.
enum Outcome {
    /// The command did its job.
    Ok,
    /// The command ran and found a problem in the user's design.
    Failed,
    /// The command was invoked wrongly; its usage text is printed.
    Usage(String),
}

/// Runs one command, turning its outcome into an exit code.
fn run(command: fn(&Args) -> Result<Outcome, ArgError>, argv: &[String], usage: &str) -> ExitCode {
    let spec = spec_for(usage);
    let args = match Args::parse(argv, &spec) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}\n");
            eprint!("{usage}");
            return ExitCode::from(2);
        }
    };
    match command(&args) {
        Ok(Outcome::Ok) => ExitCode::SUCCESS,
        Ok(Outcome::Failed) => ExitCode::from(1),
        Ok(Outcome::Usage(message)) => {
            eprintln!("error: {message}\n");
            eprint!("{usage}");
            ExitCode::from(2)
        }
        Err(err) => {
            eprintln!("error: {err}\n");
            eprint!("{usage}");
            ExitCode::from(2)
        }
    }
}

/// The accepted options for a command, keyed off its usage text so the two
/// can never drift apart.
fn spec_for(usage: &str) -> Spec {
    // Kept as one match rather than parsed out of the text: a static table
    // is checked by the compiler, a parsed one is not.
    if std::ptr::eq(usage, SEARCH_USAGE) {
        Spec {
            options: &["index"],
            flags: &[],
            repeated: &[],
        }
    } else if std::ptr::eq(usage, ADD_USAGE) {
        Spec {
            options: &["index", "project"],
            flags: &["dry-run"],
            repeated: &[],
        }
    } else if std::ptr::eq(usage, ASIC_USAGE) {
        Spec {
            options: &["liberty", "top", "output", "verilog"],
            flags: &["sv", "quiet"],
            repeated: &["param", "define", "include-dir"],
        }
    } else if std::ptr::eq(usage, BUILD_USAGE) {
        Spec {
            options: &["output", "lock"],
            flags: &["no-lock", "locked", "synth", "report", "quiet"],
            repeated: &["library"],
        }
    } else if std::ptr::eq(usage, CACHE_USAGE) {
        Spec {
            options: &["dir", "top", "output", "max-size"],
            flags: &[
                "synth",
                "lower-assertions",
                "only-top",
                "stats",
                "verify",
                "list",
                "clear",
                "quiet",
            ],
            repeated: &["param"],
        }
    } else if std::ptr::eq(usage, CHECK_USAGE) {
        Spec {
            options: &[],
            flags: &["sv", "quiet"],
            repeated: &["param", "define", "include-dir"],
        }
    } else if std::ptr::eq(usage, FMT_USAGE) {
        Spec {
            options: &["width", "indent"],
            flags: &["write", "check", "diff"],
            repeated: &[],
        }
    } else if std::ptr::eq(usage, SYNTH_USAGE) {
        Spec {
            options: &["output", "top", "fsm", "max-iterations", "lut"],
            flags: &[
                "sv",
                "report",
                "quiet",
                "gates",
                "verify",
                "independent-init-x",
                "lower-assertions",
            ],
            repeated: &["param", "define", "include-dir"],
        }
    } else if std::ptr::eq(usage, FPGA_USAGE) {
        Spec {
            options: &[
                "device",
                "top",
                "output-dir",
                "netlist",
                "chipdb",
                "bitstream",
                "decode",
                "region",
                "max-pips",
                "borrow-clock",
                "east",
                "place-effort",
                "place-round-effort",
                "place-rounds",
                "place-seed",
                "route-attempts",
                "route-passes",
                "pair-tables",
                "wide-muxes",
                "regional-clocks",
                "memories",
                "route-throughs",
                "delay-model",
                "speed-grade",
                "synthesis",
                "place-fixed-cooling",
                "place-start-acceptance",
                "place-start-window",
                "place-global",
                "place-refine",
                "place-reach",
                "place-walks",
                "place-displace",
                "place-wander",
                "timing-endpoints",
                "routed-netlist",
                "vivado-placement",
                "srl-min",
            ],
            flags: &[
                "sv",
                "list-devices",
                "report",
                "timing",
                "quiet",
                "offline",
                "verify",
                "place-schedule",
                "place-wide-moves",
                "place-hot-start",
                "timing-driven",
                "no-timing-driven",
                "pins-at-entry",
                "bin-file",
                "raw-bitfile",
                "logic-location-file",
            ],
            repeated: &[
                "param",
                "define",
                "include-dir",
                "constraints",
                "bitstream-option",
            ],
        }
    } else if std::ptr::eq(usage, LSP_USAGE) {
        Spec {
            options: &[],
            flags: &[],
            repeated: &[],
        }
    } else if std::ptr::eq(usage, TIMING_USAGE) {
        Spec {
            options: &["constraints", "period", "top", "paths", "device"],
            flags: &["sv", "hold", "cdc", "summary"],
            repeated: &["param", "define", "include-dir"],
        }
    } else if std::ptr::eq(usage, VIEWER_USAGE) {
        Spec {
            options: &["output-dir", "top", "module", "title", "max-nodes"],
            flags: &[
                "sv",
                "synth",
                "no-schematic",
                "no-doc",
                "no-source",
                "quiet",
            ],
            repeated: &["param", "define", "include-dir"],
        }
    } else if std::ptr::eq(usage, PROGRAM_USAGE) {
        Spec {
            options: &[
                "device",
                "clock",
                "expect",
                "readback",
                "read-flash",
                "write-flash",
                "warm-boot",
                "offset",
                "length",
                "sram-via",
            ],
            flags: &["list", "probe", "quiet", "capture", "ice40", "boot", "raw"],
            repeated: &[],
        }
    } else if std::ptr::eq(usage, FETCH_USAGE) {
        Spec {
            options: &[],
            flags: &["path", "offline"],
            repeated: &[],
        }
    } else if std::ptr::eq(usage, EMIT_USAGE) {
        Spec {
            options: &["format", "output"],
            flags: &["sv"],
            repeated: &["param", "define", "include-dir"],
        }
    } else if std::ptr::eq(usage, SIM_USAGE) {
        Spec {
            options: &[
                "top",
                "device",
                "until",
                "seed",
                "vcd",
                "fst",
                "assert",
                "assert-file",
                "coverage",
            ],
            flags: &["sv", "quiet", "interactive"],
            repeated: &["param", "define", "include-dir"],
        }
    } else {
        Spec {
            options: &["top", "depth", "max-k", "init", "trace", "expect-asserts"],
            flags: &["sv", "require-asserts", "lower-assertions"],
            repeated: &["param", "define", "include-dir"],
        }
    }
}

/// Reads a file into the map, reporting failures as diagnostics.
fn load(map: &mut SourceMap, path: &str, diags: &mut Diagnostics) -> Option<SourceId> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            diags.push(Diagnostic::error(format!("cannot read `{path}`: {err}")));
            return None;
        }
    };
    match map.add(path.to_string(), text) {
        Ok(id) => Some(id),
        Err(err) => {
            diags.push(Diagnostic::error(format!("cannot load `{path}`: {err}")));
            None
        }
    }
}

/// Writes to a file, or to stdout when no path is given.
fn write_out(path: Option<&str>, text: &str) -> Result<(), String> {
    match path {
        None => {
            print!("{text}");
            Ok(())
        }
        Some(path) => {
            std::fs::write(path, text).map_err(|err| format!("cannot write `{path}`: {err}"))
        }
    }
}

/// Every file a run read, each as it was named and as the file system
/// resolves it, so that nothing the run writes lands on one of them.
///
/// `reticle fpga` with no `--output-dir` writes `<top>.v` beside a design
/// whose source is `<top>.v`: before this check it replaced the user's
/// source with its own netlist. Names are compared after
/// [`std::fs::canonicalize`], so `top.v`, `./top.v` and an absolute path
/// to it are one file; a name that does not resolve (a source the flow
/// made itself, such as a family's cell library) is no file on disk and
/// cannot be written over.
struct ReadFiles(Vec<(std::path::PathBuf, String)>);

impl ReadFiles {
    /// What `map` holds, but the cell library `family` adds by name only,
    /// and the files named by `--constraints` and on the command line.
    fn of_run(args: &Args, map: &SourceMap, family: &str) -> Self {
        let library = format!("{family}_cells.v");
        let named = args
            .positionals()
            .iter()
            .chain(args.repeated("constraints"))
            .map(String::as_str);
        let mapped = map
            .files()
            .map(|(_, file)| file.name())
            .filter(|name| *name != library);
        let mut files = Vec::new();
        for name in named.chain(mapped) {
            if let Ok(canonical) = std::fs::canonicalize(name)
                && !files.iter().any(|(c, _)| *c == canonical)
            {
                files.push((canonical, name.to_owned()));
            }
        }
        Self(files)
    }

    /// The file read that writing `output` would replace, if any.
    fn clobbered_by(&self, output: &Path) -> Option<&str> {
        let canonical = std::fs::canonicalize(output).ok()?;
        self.0
            .iter()
            .find(|(read, _)| *read == canonical)
            .map(|(_, name)| name.as_str())
    }

    /// Pushes an error for each of `outputs` that is a file the run read,
    /// and says whether there was one. Called before anything is written,
    /// so a refused run leaves every file as it was.
    fn refuse_overwriting<P: AsRef<Path>>(&self, outputs: &[P], diags: &mut Diagnostics) -> bool {
        let mut refused = false;
        for output in outputs {
            let output = output.as_ref();
            if let Some(input) = self.clobbered_by(output) {
                diags.push(
                    Diagnostic::error(format!(
                        "will not write `{}`: it is `{input}`, which this run read",
                        output.display()
                    ))
                    .with_note(
                        "pass `--output-dir` to put the flow's files elsewhere, or name a \
                         different output file",
                    ),
                );
                refused = true;
            }
        }
        refused
    }
}

/// Prints diagnostics and says whether any were errors.
fn report(diags: &mut Diagnostics, map: &SourceMap) -> bool {
    diags.sort();
    eprint!("{}", diags.render(map));
    diags.has_errors()
}

/// The lowercase extension of a path, if it has one.
/// The Verilog dialect a file is read in: its extension's, except that
/// `--sv` reads a `.v` or `.vh` file as SystemVerilog, which is how a
/// project that compiles with `iverilog -g2005-sv` or Vivado's
/// SystemVerilog file type writes `.v` files that declare `int`.
fn verilog_dialect(args: &Args, path: &str) -> reticle::verilog::Dialect {
    let dialect = extension(path)
        .as_deref()
        .and_then(reticle::verilog::Dialect::for_extension)
        .unwrap_or_default();
    if args.flag("sv") && dialect == reticle::verilog::Dialect::Verilog2005 {
        reticle::verilog::Dialect::SystemVerilog
    } else {
        dialect
    }
}

fn extension(path: &str) -> Option<String> {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

/// What kind of source the files on the command line are.
#[derive(PartialEq, Eq, Clone, Copy)]
enum Input {
    /// A design already in the `.rtl` IR text format.
    Rtl,
    /// Verilog or SystemVerilog, to be elaborated into the IR.
    Verilog,
    /// VHDL, which parses but does not reach the IR yet.
    Vhdl,
}

/// Classifies a path by extension.
fn classify(path: &str) -> Option<Input> {
    match extension(path).as_deref() {
        Some("rtl") => Some(Input::Rtl),
        Some("v" | "sv" | "vh" | "svh") => Some(Input::Verilog),
        Some("vhd" | "vhdl") => Some(Input::Vhdl),
        _ => None,
    }
}

/// Loads the design named on the command line.
///
/// Either one `.rtl` file, read straight into the IR, or one or more
/// Verilog sources, which are preprocessed, parsed and elaborated. Mixing
/// the two is rejected, since an `.rtl` file is already a whole design.
/// Splits each `--param NAME=VALUE` into its two halves.
///
/// The value is whatever follows the first `=`, so `--param S="a=b"`
/// keeps its own equals sign. The elaborator parses it as a literal of
/// the source language and keeps it as a string when it is not one, so
/// nothing here has to know the difference.
fn param_overrides(args: &Args) -> Result<Vec<(String, String)>, ArgError> {
    args.repeated("param")
        .iter()
        .map(|text| match text.split_once('=') {
            Some((name, value)) if !name.is_empty() => Ok((name.to_string(), value.to_string())),
            _ => Err(ArgError::BadValue {
                option: "param".to_string(),
                value: text.clone(),
                expected: "a `NAME=VALUE` pair",
            }),
        })
        .collect()
}

/// The module `--top` names. Elaboration has chosen it already and, when
/// `--param` overrides one of its parameters, named it after the values
/// (`p$W_4` for `p` with `W = 4`), so looking `p` up by name finds nothing.
/// The elaborated top is the answer when its name is `name` followed by
/// `$`; a design read from `.rtl`, which nothing elaborated, is looked up
/// by name alone.
fn named_top(design: &Design, name: &str) -> Option<reticle::ir::ModuleId> {
    if let Some(id) = design.module_by_name(name) {
        return Some(id);
    }
    let top = design.top?;
    let elaborated = design.module(top).name.as_str();
    elaborated
        .strip_prefix(name)
        .is_some_and(|rest| rest.starts_with('$'))
        .then_some(top)
}

/// What a build was asked about placing and routing for time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimingDriven {
    /// Neither flag: the backend's default. On the 7 series that is
    /// timing-driven for a design with a clock's period and not for one
    /// without; on the iCE40 it is timing-driven whenever the timing figures
    /// are there; on every other family it is not timing-driven.
    Default,
    /// `--timing-driven`: placed and routed for time, a period or not.
    On,
    /// `--no-timing-driven`: placed and routed for wirelength and
    /// congestion alone, as a build without `--timing-driven` was before
    /// the 7 series' default changed.
    Off,
}

impl TimingDriven {
    /// Whether a 7-series build is timing-driven, given whether its design
    /// has a clock's period: by default exactly when it has one.
    fn resolve(self, has_period: bool) -> bool {
        match self {
            TimingDriven::Default => has_period,
            TimingDriven::On => true,
            TimingDriven::Off => false,
        }
    }
}

/// `--timing-driven` or `--no-timing-driven`, and never both.
fn timing_driven(args: &Args) -> Result<TimingDriven, String> {
    match (args.flag("timing-driven"), args.flag("no-timing-driven")) {
        (true, true) => Err(
            "`--timing-driven` and `--no-timing-driven` ask for opposite things; give one".into(),
        ),
        (true, false) => Ok(TimingDriven::On),
        (false, true) => Ok(TimingDriven::Off),
        (false, false) => Ok(TimingDriven::Default),
    }
}

/// Whether `--memories legacy` asked for the memory mapping from before
/// Vivado's was measured; see the usage text.
fn memories_legacy(args: &Args) -> Result<bool, ArgError> {
    match args.option("memories") {
        None | Some("vivado") => Ok(false),
        Some("legacy") => Ok(true),
        Some(other) => Err(ArgError::BadValue {
            option: "memories".to_owned(),
            value: other.to_owned(),
            expected: "`vivado` or `legacy`",
        }),
    }
}

/// Which ways through a lookup table `--route-throughs` leaves a flip-flop's
/// data (`all`, the default); see the usage text.
fn route_throughs(args: &Args) -> Result<reticle::fpga::xray::RouteThroughMode, ArgError> {
    let name = args.option("route-throughs").unwrap_or("all");
    reticle::fpga::xray::RouteThroughMode::from_name(name).ok_or_else(|| ArgError::BadValue {
        option: "route-throughs".to_owned(),
        value: name.to_owned(),
        expected: "`empty`, `all` or `off`",
    })
}

/// Whether `--synthesis legacy` asked for the netlist from before Vivado's
/// synthesis was measured; see the usage text.
fn synthesis_legacy(args: &Args) -> Result<bool, ArgError> {
    match args.option("synthesis") {
        None | Some("vivado") => Ok(false),
        Some("legacy") => Ok(true),
        Some(other) => Err(ArgError::BadValue {
            option: "synthesis".to_owned(),
            value: other.to_owned(),
            expected: "`vivado` or `legacy`",
        }),
    }
}

/// The speed grade a 7-series build times at under the fitted model: the
/// device's `speed`, which `--speed-grade` has replaced when given. A device
/// whose grade the model has no figures for is refused rather than timed by
/// another grade's, which would put every estimate a quarter off; the legacy
/// model has one set of figures for every grade and is not refused.
fn speed_grade(
    device: &reticle::fpga::Device,
    model: reticle::fpga::xray::DelayModel,
) -> Result<reticle::fpga::xray::SpeedGrade, String> {
    use reticle::fpga::xray::{DelayModel, SpeedGrade};
    match (SpeedGrade::from_name(&device.speed_grade), model) {
        (Some(grade), _) => Ok(grade),
        (None, DelayModel::Legacy) => Ok(SpeedGrade::Three),
        (None, DelayModel::Vivado) => Err(format!(
            "device `{}` declares speed grade `{}`, which the fitted delay model has no figures \
             for; pass `--speed-grade 1`, `2`, `2L` or `3`, or `--delay-model legacy`",
            device.name, device.speed_grade
        )),
    }
}

/// The delay model `--delay-model` names; see the usage text.
fn delay_model(args: &Args) -> Result<reticle::fpga::xray::DelayModel, ArgError> {
    match args.option("delay-model") {
        None => Ok(reticle::fpga::xray::DelayModel::default()),
        Some(name) => {
            reticle::fpga::xray::DelayModel::from_name(name).ok_or_else(|| ArgError::BadValue {
                option: "delay-model".to_owned(),
                value: name.to_owned(),
                expected: "`vivado` or `legacy`",
            })
        }
    }
}

fn load_design(args: &Args) -> Result<Result<(Design, SourceMap), Outcome>, ArgError> {
    load_design_keeping(args, &[])
}

/// [`load_design`], leaving out of the device's cell library the modules
/// `kept` names: the ones a build wants as the device's own cell and not as
/// the logic the library has for a simulator.
fn load_design_keeping(
    args: &Args,
    kept: &[String],
) -> Result<Result<(Design, SourceMap), Outcome>, ArgError> {
    load_design_with(args, kept, false)
}

/// [`load_design`] for a simulator: a cell the design names and does not
/// declare comes from the device's simulation library
/// ([`reticle::fpga::simulation_source`]), hard blocks included, and nothing
/// is left out for being the slice's own cell.
fn load_design_for_simulation(
    args: &Args,
) -> Result<Result<(Design, SourceMap), Outcome>, ArgError> {
    load_design_with(args, &[], true)
}

/// [`load_design_keeping`], reading the simulation library when `simulating`.
fn load_design_with(
    args: &Args,
    kept: &[String],
    simulating: bool,
) -> Result<Result<(Design, SourceMap), Outcome>, ArgError> {
    let paths = args.positionals();
    if paths.is_empty() {
        return Ok(Err(Outcome::Usage("no input file given".into())));
    }

    let mut kinds: Vec<Input> = Vec::new();
    for path in paths {
        match classify(path) {
            Some(kind) => kinds.push(kind),
            None => {
                return Ok(Err(Outcome::Usage(format!(
                    "`{path}` has no recognised extension; expected .rtl, .v, .sv, .vhd or .vhdl"
                ))));
            }
        }
    }
    if kinds.windows(2).any(|w| w[0] != w[1]) {
        return Ok(Err(Outcome::Usage(
            "every input must be the same kind: one .rtl design, or Verilog \
             sources, or VHDL sources"
                .into(),
        )));
    }

    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();

    if kinds[0] == Input::Rtl {
        if paths.len() != 1 {
            return Ok(Err(Outcome::Usage(format!(
                "expected one .rtl file, got {}",
                paths.len()
            ))));
        }
        let Some(id) = load(&mut map, &paths[0], &mut diags) else {
            report(&mut diags, &map);
            return Ok(Err(Outcome::Failed));
        };
        let text = map.file(id).text().to_string();
        return match Design::parse_text(&text, id) {
            Ok(design) => Ok(Ok((design, map))),
            Err(mut errors) => {
                report(&mut errors, &map);
                Ok(Err(Outcome::Failed))
            }
        };
    }

    if kinds[0] == Input::Vhdl {
        // VHDL analyses against the bundled std and ieee libraries, then
        // elaborates the analysed tree.
        use reticle::vhdl::sema::Design as VhdlDesign;

        let mut library =
            VhdlDesign::with_stdlib(&mut map, reticle::vhdl::Standard::default(), &mut diags);
        if report(&mut diags, &map) {
            eprintln!("error: the bundled VHDL libraries failed to parse");
            return Ok(Err(Outcome::Failed));
        }
        for path in paths {
            let Some(id) = load(&mut map, path, &mut diags) else {
                continue;
            };
            library.add_source(&map, id, "work", &mut diags);
        }
        if report(&mut diags, &map) {
            return Ok(Err(Outcome::Failed));
        }

        let mut diags = Diagnostics::new();
        let analysis = library.analyze(&map, &mut diags);
        if report(&mut diags, &map) {
            return Ok(Err(Outcome::Failed));
        }

        let mut options = reticle::vhdl::ElabOptions::new();
        options.top = args.option("top").map(str::to_string);
        options.generics = param_overrides(args)?;
        options.lower_assertions = args.flag("lower-assertions");
        let mut diags = Diagnostics::new();
        let design = reticle::vhdl::elaborate(&analysis, &options, &mut diags);
        let failed = report(&mut diags, &map);
        return match design {
            Some(design) if !failed => Ok(Ok((design, map))),
            _ => Ok(Err(Outcome::Failed)),
        };
    }

    // Verilog: parse every file, then elaborate them together so a design
    // split across files resolves its instances.
    let mut pre = verilog_preprocessor(args)?;
    let include_dirs = args.repeated("include-dir");
    let mut files = Vec::new();
    for path in paths {
        let Some(id) = load(&mut map, path, &mut diags) else {
            continue;
        };
        let dialect = verilog_dialect(args, path);
        let mut resolver = IncludesFrom(path.clone(), include_dirs);
        files.push(reticle::verilog::parse_source_in(
            &mut map,
            id,
            dialect,
            &mut pre,
            &mut resolver,
            &mut diags,
        ));
    }
    if report(&mut diags, &map) {
        return Ok(Err(Outcome::Failed));
    }

    let dialect = verilog_dialect(args, &paths[0]);
    let mut options = reticle::verilog::ElabOptions::new(dialect);
    options.top = args.option("top").map(str::to_string);
    options.params = param_overrides(args)?;
    options.lower_assertions = args.flag("lower-assertions");
    let refs: Vec<&reticle::verilog::ast::SourceFile> = files.iter().collect();
    let mut diags = Diagnostics::new();
    let mut design = reticle::verilog::elaborate(&refs, &options, &mut diags);
    // What the cell library's own sources say. Each elaboration starts its
    // diagnostics afresh: the round that found a cell missing warned of it,
    // and the round that took it from the library is the one to report.
    let mut library_diags = Diagnostics::new();
    // A cell of the target's the design names and does not declare, and
    // that the target's cell library has: that module joins the sources.
    // One round may name another, so this repeats until nothing is added.
    let device = args.option("device").and_then(reticle::fpga::target);
    let family = device.map(|device| device.family.clone());
    // What the slice has itself stays a primitive, so that mapping sees it.
    let in_silicon = |name: &str| {
        !simulating
            && family
                .as_deref()
                .is_some_and(|f| reticle::fpga::retarget(f, name).is_some())
    };
    while let (Some(family), Some(found), false) = (&family, &design, diags.has_errors()) {
        let Some(top) = found.top else { break };
        let names: Vec<String> = found
            .undefined_instances(top, &[])
            .into_iter()
            .filter_map(|(module, instance)| {
                match &found.modules[module].instances[instance].module {
                    reticle::ir::ModuleRef::Unresolved(name) if !in_silicon(name.as_str()) => {
                        Some(name.as_str().to_owned())
                    }
                    _ => None,
                }
            })
            .filter(|name| !kept.contains(name))
            .collect();
        let source = if simulating {
            reticle::fpga::simulation_source(family, &names)
        } else {
            reticle::fpga::cell_source(family, &names)
        };
        let Some(source) = source else {
            break;
        };
        let id = match map.add(format!("{family}_cells.v"), source) {
            Ok(id) => id,
            Err(err) => {
                library_diags.push(Diagnostic::error(format!(
                    "cannot load the {family} cell library: {err}"
                )));
                break;
            }
        };
        files.push(reticle::verilog::parse_source_in(
            &mut map,
            id,
            reticle::verilog::Dialect::Verilog2005,
            &mut pre,
            &mut IncludesFrom(String::new(), include_dirs),
            &mut library_diags,
        ));
        if library_diags.has_errors() {
            break;
        }
        let refs: Vec<&reticle::verilog::ast::SourceFile> = files.iter().collect();
        diags = Diagnostics::new();
        design = reticle::verilog::elaborate(&refs, &options, &mut diags);
    }
    library_diags.append(&mut diags);
    let mut diags = library_diags;
    let failed = report(&mut diags, &map);
    match design {
        Some(design) if !failed => Ok(Ok((design, map))),
        _ => Ok(Err(Outcome::Failed)),
    }
}

/// `reticle cache`: build incrementally against a store on disk.
fn cache_cmd(args: &Args) -> Result<Outcome, ArgError> {
    use reticle::cache::{BuildOptions, Cache, Language, SourceUnit, build};

    if args.flag("lower-assertions") && !args.flag("synth") {
        return Ok(Outcome::Usage(
            "`--lower-assertions` requires `--synth`".into(),
        ));
    }

    let dir = args.option("dir").unwrap_or(".reticle-cache");
    let mut storage = cache_store::FileStorage::new(dir);

    if args.flag("clear") {
        let mut cache = Cache::new(&mut storage);
        let removed = cache.len();
        cache.clear();
        if !args.flag("quiet") {
            println!("removed {removed} entries from {dir}");
        }
        return Ok(Outcome::Ok);
    }

    if args.flag("verify") {
        let cache = Cache::new(&mut storage);
        let bad = cache.verify();
        for corruption in &bad {
            eprintln!("error: {corruption}");
        }
        if !args.flag("quiet") {
            println!(
                "{} entries, {} bytes, {} damaged",
                cache.len(),
                cache.total_bytes(),
                bad.len()
            );
        }
        return Ok(if bad.is_empty() {
            Outcome::Ok
        } else {
            Outcome::Failed
        });
    }

    if args.flag("list") {
        let cache = Cache::new(&mut storage);
        for key in cache.keys() {
            match cache.peek(key) {
                Some(entry) => println!("{key}  {:>8}  {}", entry.size(), entry.producer),
                None => println!("{key}  {:>8}  <unreadable>", "?"),
            }
        }
        if !args.flag("quiet") {
            println!("{} entries, {} bytes", cache.len(), cache.total_bytes());
        }
        return Ok(Outcome::Ok);
    }

    let paths = args.positionals();
    if paths.is_empty() {
        return Ok(Outcome::Usage("no input file given".into()));
    }

    let mut units = Vec::with_capacity(paths.len());
    for path in paths {
        match std::fs::read_to_string(path) {
            Ok(text) => units.push(SourceUnit::new(path.clone(), text)),
            Err(err) => {
                eprintln!("error: cannot read {path}: {err}");
                return Ok(Outcome::Failed);
            }
        }
    }

    let mut options = BuildOptions::new(Language::Verilog);
    options.top = args.option("top").map(str::to_string);
    options.params = param_overrides(args)?;
    options.only_top = args.flag("only-top");
    options.capacity = args.u64_option("max-size")?;
    // The library has no clock; the CLI does, so entries get a timestamp.
    options.created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if args.flag("synth") {
        // `$readmemh` reads through this, like `reticle sim` does. The
        // cache records every file synthesis reads with a digest of its
        // contents and re-checks them on each hit, so editing only a
        // `.hex` file still rebuilds the netlist.
        options.synth = Some(reticle::synth::SynthOptions {
            lower_assertions: args.flag("lower-assertions"),
            ..synth_options(paths)
        });
    }

    let mut diags = Diagnostics::new();
    let result = build(&units, &options, &mut storage, &mut diags);
    let failed = report(&mut diags, &result.sources);

    if args.flag("stats") {
        print!("{}", result.report());
    }

    if failed {
        return Ok(Outcome::Failed);
    }
    let Some(design) = &result.design else {
        return Ok(Outcome::Failed);
    };
    if let Some(path) = args.option("output")
        && let Err(err) = write_out(Some(path), &design.to_text())
    {
        eprintln!("error: {err}");
        return Ok(Outcome::Failed);
    }

    if !args.flag("quiet") {
        eprintln!(
            "{}: {} modules, {} cache hits, {} misses",
            result.top.as_deref().unwrap_or("<no top>"),
            design.modules.len(),
            result.hits,
            result.misses
        );
    }
    Ok(Outcome::Ok)
}

/// Reads a registry index from one file or a directory tree of files.
fn load_index(
    path: &str,
    map: &mut SourceMap,
    diags: &mut Diagnostics,
) -> Option<reticle::ip::registry::Index> {
    use reticle::ip::registry::Index;

    // A directory is walked in sorted order, so the same tree always
    // yields the same index regardless of how the filesystem lists it.
    fn files_under(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        entries.sort();
        for entry in entries {
            if entry.is_dir() {
                files_under(&entry, out);
            } else {
                out.push(entry);
            }
        }
    }

    let root = std::path::Path::new(path);
    let mut files = Vec::new();
    if root.is_dir() {
        files_under(root, &mut files);
    } else {
        files.push(root.to_path_buf());
    }
    if files.is_empty() {
        diags.push(Diagnostic::error(format!("`{path}` holds no index files")));
        return None;
    }

    let mut index = Index::new();
    for file in files {
        let name = file.to_string_lossy().into_owned();
        let Some(id) = load(map, &name, diags) else {
            continue;
        };
        let text = map.file(id).text().to_string();
        for entry in Index::parse(&text, id, diags).entries() {
            index.insert(entry.clone());
        }
    }
    Some(index)
}

/// `reticle search`: find packages in a registry index.
fn search(args: &Args) -> Result<Outcome, ArgError> {
    let Some(index_path) = args.option("index") else {
        return Ok(Outcome::Usage("no index given; pass --index".into()));
    };
    let query = match args.positionals() {
        [one] => one.clone(),
        [] => return Ok(Outcome::Usage("no search query given".into())),
        many => many.join(" "),
    };
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let Some(index) = load_index(index_path, &mut map, &mut diags) else {
        report(&mut diags, &map);
        return Ok(Outcome::Failed);
    };
    if report(&mut diags, &map) {
        return Ok(Outcome::Failed);
    }
    let matches = index.search(&query);
    if matches.is_empty() {
        eprintln!("note: nothing in the index matches `{query}`");
        return Ok(Outcome::Ok);
    }
    for m in matches {
        let yanked = if m.yanked { "  (yanked)" } else { "" };
        match &m.description {
            Some(text) => println!("{} {}  {text}{yanked}", m.name, m.version),
            None => println!("{} {}{yanked}", m.name, m.version),
        }
    }
    Ok(Outcome::Ok)
}

/// `reticle add`: add a dependency to a project from a registry index.
fn add(args: &Args) -> Result<Outcome, ArgError> {
    use reticle::ip::manifest::VersionReq;
    use reticle::ip::registry::{ProjectFile, add as add_dependency};

    let Some(index_path) = args.option("index") else {
        return Ok(Outcome::Usage("no index given; pass --index".into()));
    };
    let (name, req_text) = match args.positionals() {
        [name] => (name.clone(), "*".to_string()),
        [name, req] => (name.clone(), req.clone()),
        [] => return Ok(Outcome::Usage("no package named".into())),
        _ => {
            return Ok(Outcome::Usage(
                "expected a package and at most one requirement".into(),
            ));
        }
    };
    let Some(req) = VersionReq::parse(&req_text) else {
        return Ok(Outcome::Usage(format!(
            "`{req_text}` is not a version requirement; use 1.2.3, ^1.2.3, >=1.2.3 or *"
        )));
    };

    let manifest = args.option("project").unwrap_or("reticle.proj").to_string();
    let text = match std::fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("error: cannot read `{manifest}`: {err}");
            return Ok(Outcome::Failed);
        }
    };

    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let Some(project) = reticle::ip::load_project(&mut map, manifest.clone(), &text, &mut diags)
    else {
        report(&mut diags, &map);
        return Ok(Outcome::Failed);
    };
    let Some(index) = load_index(index_path, &mut map, &mut diags) else {
        report(&mut diags, &map);
        return Ok(Outcome::Failed);
    };
    if report(&mut diags, &map) {
        return Ok(Outcome::Failed);
    }

    let file = ProjectFile {
        project: &project,
        text: &text,
    };
    let added = match add_dependency(&file, &name, &req, &index) {
        Ok(added) => added,
        Err(err) => {
            let mut one = Diagnostics::new();
            one.push(err.diagnostic());
            report(&mut one, &map);
            return Ok(Outcome::Failed);
        }
    };

    if args.flag("dry-run") {
        print!("{}", added.text);
        return Ok(Outcome::Ok);
    }
    if let Err(err) = std::fs::write(&manifest, &added.text) {
        eprintln!("error: cannot write `{manifest}`: {err}");
        return Ok(Outcome::Failed);
    }
    eprintln!("note: added {name} {} to {manifest}", added.version);
    Ok(Outcome::Ok)
}

/// `reticle asic`: map onto a Liberty library and report area and timing.
fn asic(args: &Args) -> Result<Outcome, ArgError> {
    use reticle::asic::liberty::Library;
    use reticle::asic::{AsicOptions, synthesize_asic};

    let Some(lib_path) = args.option("liberty") else {
        return Ok(Outcome::Usage("no library given; pass --liberty".into()));
    };
    let (mut design, mut map) = match load_design(args)? {
        Ok(pair) => pair,
        Err(outcome) => return Ok(outcome),
    };

    let mut diags = Diagnostics::new();
    let Some(id) = load(&mut map, lib_path, &mut diags) else {
        report(&mut diags, &map);
        return Ok(Outcome::Failed);
    };
    let text = map.file(id).text().to_string();
    let Some(library) = Library::parse(&text, id, &mut diags) else {
        report(&mut diags, &map);
        return Ok(Outcome::Failed);
    };
    if report(&mut diags, &map) {
        return Ok(Outcome::Failed);
    }

    let top = match args.option("top") {
        Some(name) => match named_top(&design, name) {
            Some(id) => id,
            None => return Ok(Outcome::Usage(format!("no module named `{name}`"))),
        },
        None => match design.top {
            Some(id) => id,
            None => {
                return Ok(Outcome::Usage(
                    "the design names no top module; pass --top".into(),
                ));
            }
        },
    };

    let mut diags = Diagnostics::new();
    let result = synthesize_asic(
        &mut design,
        top,
        &library,
        &AsicOptions {
            synth: synth_options(args.positionals()),
            ..AsicOptions::default()
        },
        &mut diags,
    );
    let failed = report(&mut diags, &map);
    let report_ = match result {
        Ok(report_) => report_,
        Err(err) => {
            eprintln!("error: {err}");
            return Ok(Outcome::Failed);
        }
    };
    print!("{}", report_.to_text());
    if failed {
        return Ok(Outcome::Failed);
    }

    if let Some(path) = args.option("output")
        && let Err(message) = write_out(Some(path), &design.to_text())
    {
        eprintln!("error: {message}");
        return Ok(Outcome::Failed);
    }
    if let Some(path) = args.option("verilog") {
        match reticle::ir::emit::emit(&design, reticle::ir::emit::Format::Verilog) {
            Ok(text) => {
                if let Err(message) = write_out(Some(path), &text) {
                    eprintln!("error: {message}");
                    return Ok(Outcome::Failed);
                }
            }
            Err(err) => {
                eprintln!("error: {err}");
                return Ok(Outcome::Failed);
            }
        }
    }
    Ok(Outcome::Ok)
}

/// How deep under a `library` root a package may sit.
///
/// Deep enough for any category scheme anyone will defend, shallow
/// enough that a root pointed at a home directory by mistake stops
/// rather than reading a disk.
const LIBRARY_DEPTH: usize = 8;

/// Every `reticle.ip` under the library root `root`, as the index wants
/// them: `(path, text)` with the path relative to the project manifest.
///
/// This recursion is the whole of the filesystem's part in resolving a
/// dependency by name, and it lives here because `src/` does no I/O (see
/// `CONTRIBUTING.md`). Three rules worth knowing:
///
/// - **A directory holding a `reticle.ip` is not descended into.** A
///   package inside a package is not a thing, and this keeps the walk off
///   every `rtl/`, `sw/` and `tb/` in the library.
/// - **A symbolic link to a directory is not followed**, so a loop cannot
///   hang the walk and a link into the library cannot index a package
///   twice under two names.
/// - **Entries are sorted** at every level, because `read_dir` returns
///   filesystem order and an index that reaches a lock file may not
///   depend on it. (The index sorts as well; this makes the two agree
///   about which of two equal paths came first.)
fn library_manifests(base: &std::path::Path, root: &str) -> Result<Vec<(String, String)>, String> {
    fn descend(
        dir: &std::path::Path,
        prefix: &str,
        depth: usize,
        out: &mut Vec<(String, String)>,
    ) -> Result<(), String> {
        let manifest = dir.join(reticle::ip::library::MANIFEST_NAME);
        if manifest.is_file() {
            let text = std::fs::read_to_string(&manifest)
                .map_err(|err| format!("cannot read `{}`: {err}", manifest.display()))?;
            out.push((
                reticle::ip::library::entry_path(prefix, reticle::ip::library::MANIFEST_NAME),
                text,
            ));
            return Ok(());
        }
        if depth >= LIBRARY_DEPTH {
            return Ok(());
        }
        let entries = std::fs::read_dir(dir)
            .map_err(|err| format!("cannot read `{}`: {err}", dir.display()))?;
        let mut names: Vec<String> = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| format!("cannot read `{}`: {err}", dir.display()))?;
            // `file_type` does not follow a link, so a linked directory
            // is skipped rather than walked.
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if is_dir && !name.starts_with('.') {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            descend(
                &dir.join(&name),
                &reticle::ip::library::entry_path(prefix, &name),
                depth + 1,
                out,
            )?;
        }
        Ok(())
    }

    let start = base.join(root);
    if !start.is_dir() {
        return Err(format!(
            "the IP library root `{root}` is not a directory (`{}`)",
            start.display()
        ));
    }
    let mut out = Vec::new();
    descend(&start, root, 0, &mut out)?;
    out.sort();
    Ok(out)
}

/// `reticle build`: resolve a project's IP and elaborate it.
fn build(args: &Args) -> Result<Outcome, ArgError> {
    use reticle::ip::{LibraryIndex, PathProvider, elaborate, load_project, resolve};

    let manifest = match args.positionals() {
        [] => "reticle.proj".to_string(),
        [one] => one.clone(),
        many => {
            return Ok(Outcome::Usage(format!(
                "expected one project manifest, got {}",
                many.len()
            )));
        }
    };
    let text = match std::fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("error: cannot read `{manifest}`: {err}");
            return Ok(Outcome::Failed);
        }
    };

    // Paths in a manifest are relative to the directory holding it, so the
    // provider is rooted there rather than at the current directory.
    let root = std::path::Path::new(&manifest)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf();

    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let Some(project) = load_project(&mut map, manifest.clone(), &text, &mut diags) else {
        report(&mut diags, &map);
        return Ok(Outcome::Failed);
    };

    // Where to look a dependency's name up: the manifest's `library`
    // lines first, then any --library, each one once however many times
    // it is named.
    let mut roots: Vec<String> = Vec::new();
    for named in project
        .libraries
        .iter()
        .chain(args.repeated("library").iter())
    {
        if !roots.iter().any(|r| r == named) {
            roots.push(named.clone());
        }
    }
    let mut manifests = Vec::new();
    for named in &roots {
        match library_manifests(&root, named) {
            Ok(found) => manifests.extend(found),
            Err(message) => {
                eprintln!("error: {message}");
                return Ok(Outcome::Failed);
            }
        }
    }
    let library = LibraryIndex::from_manifests(roots, manifests);
    if args.flag("report") && !library.is_empty() {
        eprintln!(
            "note: the IP library holds {} package(s) under {}",
            library.entries().len(),
            library
                .roots()
                .iter()
                .map(|r| format!("`{r}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    // The library never touches the filesystem: it asks through this
    // closure, and the CLI owns every read.
    let read_root = root.clone();
    let mut provider = PathProvider::new(".", move |path: &str| {
        std::fs::read_to_string(read_root.join(path)).ok()
    })
    .with_library(library);

    let mut resolved = resolve(map, &project, &mut provider, &mut diags);
    let elaboration = elaborate(&project, &mut resolved, &mut diags);

    let lock_path = args
        .option("lock")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.join("reticle.lock"));

    // --locked: the lock file must already describe this resolution. It
    // is read into the build's source map, so the diagnostic points into
    // the file like every other one.
    if args.flag("locked") && resolved.is_complete() {
        let text = match std::fs::read_to_string(&lock_path) {
            Ok(text) => text,
            Err(err) => {
                eprintln!("error: cannot read `{}`: {err}", lock_path.display());
                return Ok(Outcome::Failed);
            }
        };
        let name = lock_path.display().to_string();
        match resolved.source_map_mut().add(name, &text) {
            Ok(file) => {
                let old = reticle::ip::LockFile::parse(&text, file, &mut diags);
                if let Some(diagnostic) =
                    old.mismatch(&resolved.lock, reticle::source::Span::new(file, 0, 0))
                {
                    diags.push(diagnostic);
                }
            }
            Err(err) => {
                eprintln!("error: cannot read `{}`: {err}", lock_path.display());
                return Ok(Outcome::Failed);
            }
        }
    }

    let map = resolved.source_map();
    let failed = report(&mut diags, map);

    if args.flag("report") {
        eprint!("{}", elaboration.report());
    }

    if !args.flag("no-lock")
        && !args.flag("locked")
        && resolved.is_complete()
        && let Err(err) = std::fs::write(&lock_path, resolved.lock.to_text())
    {
        eprintln!("error: cannot write `{}`: {err}", lock_path.display());
        return Ok(Outcome::Failed);
    }

    let Some(mut design) = elaboration.design else {
        if !failed {
            eprintln!("error: the project produced no design");
        }
        return Ok(Outcome::Failed);
    };
    if failed {
        return Ok(Outcome::Failed);
    }

    if args.flag("synth") {
        let mut diags = Diagnostics::new();
        let options = synth_options(std::slice::from_ref(&manifest));
        let stats = reticle::synth::run(&mut design, &options, &mut diags);
        if report(&mut diags, map) {
            return Ok(Outcome::Failed);
        }
        if args.flag("report") {
            eprint!("{}", stats.render(Some(map)));
        }
    }

    if let Some(path) = args.option("output")
        && let Err(message) = write_out(Some(path), &design.to_text())
    {
        eprintln!("error: {message}");
        return Ok(Outcome::Failed);
    }

    if !args.flag("quiet") {
        eprintln!(
            "note: built `{}`: {} module(s) from {} source(s)",
            project.name,
            design.modules.len(),
            elaboration.sources.len()
        );
    }
    Ok(Outcome::Ok)
}

/// `reticle fmt`: lay source back out in one house style.
fn fmt(args: &Args) -> Result<Outcome, ArgError> {
    use reticle::fmt_doc::{FormatOptions, Indent};

    let paths = args.positionals();
    if paths.is_empty() {
        return Ok(Outcome::Usage("no input file given".into()));
    }
    if args.flag("write") && args.flag("check") {
        return Ok(Outcome::Usage(
            "--write and --check do opposite things; pick one".into(),
        ));
    }

    let mut options = FormatOptions::default();
    if let Some(width) = args.u32_option("width")? {
        options.line_width = width as usize;
    }
    if let Some(indent) = args.option("indent") {
        options.indent = if indent.eq_ignore_ascii_case("tab") {
            Indent::Tabs
        } else {
            match indent.parse::<usize>() {
                Ok(n) => Indent::Spaces(n),
                Err(_) => {
                    return Ok(Outcome::Usage(format!(
                        "`--indent {indent}` is not a number of spaces or `tab`"
                    )));
                }
            }
        };
    }

    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut would_change = Vec::new();
    let mut failed = false;

    for path in paths {
        let Some(kind) = classify(path) else {
            diags.push(
                Diagnostic::error(format!("`{path}` is not a Verilog or VHDL source"))
                    .with_note("expected .v, .sv, .vh, .svh, .vhd or .vhdl"),
            );
            failed = true;
            continue;
        };
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => {
                diags.push(Diagnostic::error(format!("cannot read `{path}`: {err}")));
                failed = true;
                continue;
            }
        };

        let result = match kind {
            Input::Verilog => {
                let dialect = extension(path)
                    .as_deref()
                    .and_then(reticle::verilog::Dialect::for_extension)
                    .unwrap_or_default();
                reticle::verilog::format::format_check(&text, dialect, &options)
            }
            Input::Vhdl => reticle::vhdl::format::format_check(
                &text,
                reticle::vhdl::Standard::default(),
                &options,
            ),
            Input::Rtl => {
                diags.push(
                    Diagnostic::error(format!("`{path}` is an IR file, not HDL source"))
                        .with_note("the .rtl text format is already canonical"),
                );
                failed = true;
                continue;
            }
        };

        let check = match result {
            Ok(check) => check,
            Err(mut errors) => {
                // The file does not parse, so formatting it would risk
                // damaging it. Report and leave it alone.
                let id = match map.add(path.clone(), text) {
                    Ok(id) => id,
                    Err(err) => {
                        diags.push(Diagnostic::error(format!("cannot load `{path}`: {err}")));
                        failed = true;
                        continue;
                    }
                };
                let _ = id;
                diags.append(&mut errors);
                failed = true;
                continue;
            }
        };

        if check.changed {
            would_change.push(path.clone());
        }
        if args.flag("check") {
            if check.changed && args.flag("diff") {
                print!("{}", check.diff);
            }
        } else if args.flag("write") {
            if check.changed
                && let Err(err) = std::fs::write(path, &check.formatted)
            {
                diags.push(Diagnostic::error(format!("cannot write `{path}`: {err}")));
                failed = true;
            }
        } else if args.flag("diff") {
            print!("{}", check.diff);
        } else {
            print!("{}", check.formatted);
        }
    }

    // The diagnostics above carry no spans (they are file-level), so an
    // empty map renders them fine.
    if report(&mut diags, &map) {
        failed = true;
    }

    if args.flag("check") && !would_change.is_empty() {
        for path in &would_change {
            eprintln!("would reformat {path}");
        }
        eprintln!("{} file(s) would change", would_change.len());
        return Ok(Outcome::Failed);
    }
    if args.flag("write") && !would_change.is_empty() {
        eprintln!("reformatted {} file(s)", would_change.len());
    }
    Ok(if failed { Outcome::Failed } else { Outcome::Ok })
}

/// `reticle check`: parse every file and report what is wrong with it.
fn check(args: &Args) -> Result<Outcome, ArgError> {
    let paths = args.positionals();
    if paths.is_empty() {
        return Ok(Outcome::Usage("no input file given".into()));
    }
    let mut pre = verilog_preprocessor(args)?;
    let include_dirs = args.repeated("include-dir");
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut checked = 0usize;

    for path in paths {
        let Some(id) = load(&mut map, path, &mut diags) else {
            continue;
        };
        let text = map.file(id).text().to_string();
        match extension(path).as_deref() {
            Some("rtl") => match Design::parse_text(&text, id) {
                Ok(design) => {
                    let mut errors = reticle::ir::validate::validate(&design);
                    diags.append(&mut errors);
                    checked += 1;
                }
                Err(mut errors) => diags.append(&mut errors),
            },
            Some("v" | "sv" | "vh" | "svh") => {
                let mut resolver = IncludesFrom(path.clone(), include_dirs);
                let dialect = verilog_dialect(args, path);
                let file = reticle::verilog::parse_source_in(
                    &mut map,
                    id,
                    dialect,
                    &mut pre,
                    &mut resolver,
                    &mut diags,
                );
                checked += file.items.len().min(1);
            }
            Some("vhd" | "vhdl") => {
                let file = reticle::vhdl::parse_source(
                    &map,
                    id,
                    reticle::vhdl::Standard::default(),
                    &mut diags,
                );
                checked += file.units.len().min(1);
            }
            _ => diags.push(
                Diagnostic::warning(format!("`{path}` has no recognised extension"))
                    .with_note("expected .rtl, .v, .sv, .vh, .svh, .vhd or .vhdl"),
            ),
        }
    }

    let failed = report(&mut diags, &map);
    if !args.flag("quiet") && !failed {
        eprintln!("note: checked {checked} file(s), no errors");
    }
    Ok(if failed { Outcome::Failed } else { Outcome::Ok })
}

/// Resolves `` `include `` relative to the including file's directory,
/// then in each `--include-dir` in the order given.
struct IncludesFrom<'a>(String, &'a [String]);

impl reticle::verilog::IncludeResolver for IncludesFrom<'_> {
    fn resolve(&mut self, path: &str, _from: SourceId) -> Option<(String, String)> {
        let base = Path::new(&self.0).parent().unwrap_or(Path::new("."));
        std::iter::once(base)
            .chain(self.1.iter().map(Path::new))
            .find_map(|dir| {
                let full = dir.join(path);
                let text = std::fs::read_to_string(&full).ok()?;
                Some((full.to_string_lossy().into_owned(), text))
            })
    }
}

/// A preprocessor with every `--define NAME[=VALUE]` predefined. A
/// define with no value is defined empty, as `+define+NAME` is.
fn verilog_preprocessor(args: &Args) -> Result<reticle::verilog::Preprocessor, ArgError> {
    let mut pre = reticle::verilog::Preprocessor::new();
    for text in args.repeated("define") {
        let (name, body) = text.split_once('=').unwrap_or((text.as_str(), ""));
        let valid = name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
        if !valid {
            return Err(ArgError::BadValue {
                option: "define".to_string(),
                value: text.clone(),
                expected: "a macro name, optionally followed by `=VALUE`",
            });
        }
        pre = pre.define(name, body);
    }
    Ok(pre)
}

/// `reticle synth`: processes to cells, then optimisation.
fn synth(args: &Args) -> Result<Outcome, ArgError> {
    use reticle::synth::{FsmEncoding, SynthOptions};

    // Validate the options before touching the filesystem, so a bad flag is
    // reported as a usage error rather than masked by a missing file.
    let lut = args.u32_option("lut")?;
    if let Some(k) = lut
        && !(2..=8).contains(&k)
    {
        return Ok(Outcome::Usage(format!(
            "`--lut {k}` is out of range; k must be 2 to 8"
        )));
    }
    if lut.is_some() && args.flag("gates") {
        return Ok(Outcome::Usage(
            "--lut and --gates are different targets; pick one".into(),
        ));
    }
    if args.flag("independent-init-x") && !args.flag("verify") {
        return Ok(Outcome::Usage(
            "`--independent-init-x` requires `--verify`".into(),
        ));
    }

    let (mut design, map) = match load_design(args)? {
        Ok(pair) => pair,
        Err(outcome) => return Ok(outcome),
    };

    let mut options = SynthOptions {
        lower_assertions: args.flag("lower-assertions"),
        couple_initial_x: !args.flag("independent-init-x"),
        ..synth_options(args.positionals())
    };
    if let Some(name) = args.option("fsm") {
        match FsmEncoding::from_attr(name) {
            Some(encoding) => options.fsm_encoding = encoding,
            None => {
                return Ok(Outcome::Usage(format!(
                    "`--fsm {name}` is not one of auto, binary, one-hot, gray, none"
                )));
            }
        }
    }
    if let Some(n) = args.u32_option("max-iterations")? {
        options.max_iterations = n;
    }
    options.verify_equivalence = args.flag("verify");
    if let Some(top) = args.option("top") {
        match named_top(&design, top) {
            Some(id) => design.top = Some(id),
            None => return Ok(Outcome::Usage(format!("no module named `{top}`"))),
        }
    }

    let mut diags = Diagnostics::new();
    let stats = reticle::synth::run(&mut design, &options, &mut diags);
    let failed = report(&mut diags, &map);
    if args.flag("report") {
        eprint!("{}", stats.render(Some(&map)));
    }
    if failed {
        return Ok(Outcome::Failed);
    }

    // Technology mapping is a separate step: generic synthesis first, so
    // inference still sees arithmetic and memories, then the logic that is
    // left over is covered by LUTs or gates.
    if lut.is_some() || args.flag("gates") {
        use reticle::synth::cells::GateLibrary;
        use reticle::synth::techmap::{MapOptions, MapVerifyOptions, Target, map_module_checked};

        let library = GateLibrary::generic();
        let target = match lut {
            Some(k) => Target::Lut(k),
            None => Target::Gates(&library),
        };
        let map_options = MapOptions {
            target,
            ..MapOptions::default()
        };
        // `--verify` covers mapping too. It has to be asked for again here
        // because `synth::run` is over by this point: the option inside it
        // proves the optimised netlist against the lowering, and the mapping
        // happens after that. A mapper that covered one cone wrongly reached
        // a board through exactly that gap.
        let verify = args.flag("verify").then(MapVerifyOptions::default);
        let mut wrong = false;
        let ids: Vec<_> = design.modules.iter().map(|(id, _)| id).collect();
        for id in ids {
            let (stats, equivalence) =
                map_module_checked(&mut design.modules[id], &map_options, verify.as_ref());
            if args.flag("report") {
                eprintln!(
                    "map {}: {} cells, depth {}, area {:.0} (aig {} -> {} nodes)",
                    design.modules[id].name,
                    stats.cells,
                    stats.depth,
                    stats.area,
                    stats.before.nodes,
                    stats.after.nodes
                );
            }
            let Some(equivalence) = equivalence else {
                continue;
            };
            let name = design.modules[id].name.clone();
            if equivalence.wrong() {
                eprintln!("error: mapping {name}: {}", equivalence.render());
                wrong = true;
            } else if !equivalence.proved() {
                eprintln!("warning: mapping {name}: {}", equivalence.render());
            } else if !args.flag("quiet") {
                eprintln!("note: mapping {name}: {}", equivalence.render());
            }
        }
        if wrong {
            return Ok(Outcome::Failed);
        }
    }
    if let Err(message) = write_out(args.option("output"), &design.to_text()) {
        eprintln!("error: {message}");
        return Ok(Outcome::Failed);
    }
    if !args.flag("quiet") {
        eprintln!("note: synthesised {} module(s)", design.modules.len());
    }
    Ok(Outcome::Ok)
}

/// `reticle fpga`: the whole target flow, ending in nextpnr's inputs.
/// The `write_bitstream` options: an XDC's `set_property ... [current_design]`
/// first, then the `--bitstream-option`s, which override one of the same name;
/// understood and checked against each other.
fn xc7_bitstream_options(
    args: &Args,
    constraints: &reticle::fpga::Constraints,
) -> Result<reticle::fpga::xc7::options::BitstreamOptions, String> {
    let mut options = reticle::fpga::xc7::options::BitstreamOptions::default();
    for (name, value, _) in &constraints.bitstream_options {
        options
            .set(name, value)
            .map_err(|e| format!("the constraints' `{name} {value}`: {e}"))?;
    }
    for text in args.repeated("bitstream-option") {
        let Some((name, value)) = text.split_once('=') else {
            return Err(format!("`--bitstream-option {text}` is not `NAME=VALUE`"));
        };
        options.set(name, value).map_err(|e| e.to_string())?;
    }
    // What the design's configuration primitives allow is checked once they
    // are placed: see `BitstreamOptions::check`.
    options.check_options().map_err(|e| e.to_string())?;
    let (year, month, day, time) = utc_now();
    options.resolve_timestamp(year, month, day, time);
    Ok(options)
}

/// The date and time now, in UTC, which is all the standard library knows:
/// `USR_ACCESS=TIMESTAMP` is the one thing that asks, and Vivado writes the
/// local time there, so the two differ by the zone.
fn utc_now() -> (u32, u32, u32, (u32, u32, u32)) {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = i64::try_from(seconds / 86_400).unwrap_or(0);
    let of_day = u32::try_from(seconds % 86_400).unwrap_or(0);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let year = u32::try_from(yoe + era * 400 + i64::from(month <= 2)).unwrap_or(2000);
    (
        year,
        month,
        day,
        (of_day / 3600, of_day / 60 % 60, of_day % 60),
    )
}

/// A 7-series bitstream's side file: `--bin-file`'s `.bin`,
/// `--raw-bitfile`'s `.rbt` or `--logic-location-file`'s `.ll`, beside it.
fn xc7_side_file(bitstream: &str, extension: &str) -> String {
    format!(
        "{}.{extension}",
        bitstream.strip_suffix(".bit").unwrap_or(bitstream)
    )
}

/// The `.bin` an UltraScale+ bitstream is written with, for the kernel's
/// FPGA manager.
fn uray_bin_file(bitstream: &str) -> std::path::PathBuf {
    Path::new(bitstream).with_extension("bin")
}

/// What `--vivado-placement <f>` writes: the placement itself, then its
/// netlist, its constraints and its routes beside it.
fn vivado_placement_files(path: &str) -> [std::path::PathBuf; 4] {
    let stem = Path::new(path);
    [
        stem.to_path_buf(),
        stem.with_extension("v"),
        stem.with_extension("xdc"),
        stem.with_extension("routes.tcl"),
    ]
}

/// Every file `reticle fpga` writes under a name its options give, as
/// opposed to the ones the export names in `--output-dir`: what
/// [`ReadFiles::refuse_overwriting`] checks before synthesis starts.
fn fpga_named_outputs(args: &Args, family: &str) -> Vec<std::path::PathBuf> {
    let mut outputs: Vec<std::path::PathBuf> = ["netlist", "timing-endpoints", "routed-netlist"]
        .iter()
        .filter_map(|option| args.option(option))
        .map(std::path::PathBuf::from)
        .collect();
    if let Some(path) = args.option("bitstream") {
        outputs.push(path.into());
        if family == "xc7" {
            for (flag, extension) in [
                ("bin-file", "bin"),
                ("raw-bitfile", "rbt"),
                ("logic-location-file", "ll"),
            ] {
                if args.flag(flag) {
                    outputs.push(xc7_side_file(path, extension).into());
                }
            }
        } else if family == "uray" {
            outputs.push(uray_bin_file(path));
        }
    }
    if let Some(path) = args.option("vivado-placement") {
        outputs.extend(vivado_placement_files(path));
    }
    outputs
}

/// `--bin-file` and `--raw-bitfile`: the same stream as `bytes`, beside it.
fn write_xc7_side_files(
    args: &Args,
    header: &reticle::fpga::xc7::BitHeader,
    path: &str,
    bytes: &[u8],
) -> Result<(), String> {
    use reticle::fpga::xc7;
    let payload = xc7::bit_payload(bytes).map_err(|e| e.to_string())?;
    if args.flag("bin-file") {
        let bin = xc7_side_file(path, "bin");
        std::fs::write(&bin, payload).map_err(|e| format!("cannot write `{bin}`: {e}"))?;
    }
    if args.flag("raw-bitfile") {
        let rbt = xc7_side_file(path, "rbt");
        let text = xc7::options::raw_bitfile(header, "artix7", payload);
        std::fs::write(&rbt, text).map_err(|e| format!("cannot write `{rbt}`: {e}"))?;
    }
    Ok(())
}

/// `reticle fpga --decode`: what a 7-series `.bit`, from any tool, holds.
/// One line for each feature the database names, as `<tile> <feature>`, then
/// one for each set bit it does not, as `? <tile> <frame>_<bit>`, in the
/// spelling of a `segbits` file.
fn decode_xc7_bit(
    args: &Args,
    device: &reticle::fpga::Device,
    path: &str,
) -> Result<String, String> {
    use reticle::fpga::xc7;
    use reticle::fpga::xray::{XrayDatabase, XrayOptions};
    use std::fmt::Write as _;
    if device.family != "xc7" {
        return Err(format!(
            "`--decode` reads a 7-series bitstream, and `{}` is not one",
            device.name
        ));
    }
    let root = datadir::PRJXRAY
        .locate(args.option("chipdb"), args.flag("offline"))
        .map_err(|err| format!("`--decode` needs a chip database: {err}"))?;
    let root = root.to_string_lossy().into_owned();
    let files = DiskFiles::for_sources(&[]);
    let db = XrayDatabase::open(&files, &root, &device.name, &XrayOptions::new())
        .map_err(|e| e.to_string())?;
    let part = db.part(&files).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read `{path}`: {e}"))?;
    let read = xc7::read_bit(&bytes).map_err(|e| e.to_string())?;
    let frames = read.image(part.layout.clone()).map_err(|e| e.to_string())?;
    let decoded = db.decode(&files, &frames).map_err(|e| e.to_string())?;
    let mut out = String::new();
    for (tile, feature) in &decoded.features {
        let _ = writeln!(out, "{tile} {feature}");
    }
    for (tile, bit) in &decoded.leftovers {
        let _ = writeln!(out, "? {tile} {:02}_{:02}", bit.row, bit.col);
    }
    for fault in &decoded.ecc_faults {
        let _ = writeln!(
            out,
            "! {:#010x} ecc {:#06x} wants {:#06x}",
            fault.address.to_u32(),
            fault.found,
            fault.wanted
        );
    }
    eprint!("{}", decoded.to_text());
    Ok(out)
}

fn fpga(args: &Args) -> Result<Outcome, ArgError> {
    use reticle::fpga::{
        Constraints, FpgaOptions, PnrRoute, builtin_devices, check_nextpnr_json, export_nextpnr,
        export_vendor, pnr_route, synthesize_for, target,
    };

    if args.flag("list-devices") {
        for device in builtin_devices().devices().iter() {
            println!(
                "{:<16} {:<10} {}-LUT",
                device.name, device.family, device.lut_size
            );
        }
        return Ok(Outcome::Ok);
    }

    let Some(device_name) = args.option("device") else {
        return Ok(Outcome::Usage(
            "no device given; pass --device, or --list-devices to see them".into(),
        ));
    };
    let Some(device) = target(device_name) else {
        let known: Vec<&str> = builtin_devices()
            .devices()
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        return Ok(Outcome::Usage(format!(
            "unknown device `{device_name}`; known devices are {}",
            known.join(", ")
        )));
    };
    // `--speed-grade`: the part's grade in place of the device's, for the
    // delay model and for anything that names the part. See `speed_grade`.
    let graded;
    let device = match args.option("speed-grade") {
        None => device,
        Some(name) => {
            let grade =
                reticle::fpga::xray::SpeedGrade::from_name(name).filter(|_| device.family == "xc7");
            let Some(grade) = grade else {
                return Err(ArgError::BadValue {
                    option: "speed-grade".to_owned(),
                    value: name.to_owned(),
                    expected: "`1`, `2`, `2L` or `3`, on a 7-series device",
                });
            };
            // `2L` is spelled as given, since Vivado's part is `-2L`; it is
            // timed as `2`.
            let spelled = if grade == reticle::fpga::xray::SpeedGrade::Two {
                name.trim_start_matches('-').to_owned()
            } else {
                grade.name().to_owned()
            };
            graded = reticle::fpga::Device {
                speed_grade: spelled,
                ..device.clone()
            };
            &graded
        }
    };

    if let Some(path) = args.option("decode") {
        return Ok(match decode_xc7_bit(args, device, path) {
            Ok(text) => {
                print!("{text}");
                Outcome::Ok
            }
            Err(message) => {
                eprintln!("error: {message}");
                Outcome::Failed
            }
        });
    }

    // A named `MUXF7` is that cell here, as long as wide multiplexers are on:
    // `fpga::techcells::legalise_wide_muxes` says what becomes of one a slice
    // cannot hold. With them off it is the logic the cell library has, as it
    // was before they could be placed.
    let wide_muxes = match args.option("wide-muxes") {
        None | Some("on") => true,
        Some("off") => false,
        Some(other) => {
            return Err(ArgError::BadValue {
                option: "wide-muxes".to_owned(),
                value: other.to_owned(),
                expected: "`on` or `off`",
            });
        }
    };
    // A distributed RAM named in a design is the device's cell too, unless
    // the build asked for the mapping before, which made it logic.
    let vivado_memories = !memories_legacy(args)?;
    let kept: Vec<String> = device
        .bels
        .iter()
        .filter(|b| {
            use reticle::fpga::BelRole::{
                Bscan, Capture, Dna, Efuse, FrameEcc, Icap, LutRam, Mux7, Mux8, Startup, UsrAccess,
            };
            (wide_muxes && matches!(b.role, Mux7 | Mux8))
                || (vivado_memories && device.family == "xc7" && b.role == LutRam)
                // A configuration primitive the cell library models for a
                // simulator is the configuration tile's site to a build.
                || matches!(
                    b.role,
                    Bscan | Capture | Dna | Efuse | FrameEcc | Icap | Startup | UsrAccess
                )
        })
        .map(|b| b.name.clone())
        .collect();
    let (mut design, mut map) = match load_design_keeping(args, &kept)? {
        Ok(pair) => pair,
        Err(outcome) => return Ok(outcome),
    };
    let Some(top) = design.top else {
        return Ok(Outcome::Usage(
            "the design names no top module; pass --top".into(),
        ));
    };

    // Constraints come from the file first, then from attributes in the
    // source, so an attribute cannot silently override an explicit pin.
    // Several files are read in the order given, each behind the ones
    // before it as attributes are behind them all: a board's pins in one,
    // and what one part of a family needs besides in another.
    let mut diags = Diagnostics::new();
    let mut constraints = Constraints::new();
    for path in args.repeated("constraints") {
        let Some(id) = load(&mut map, path, &mut diags) else {
            report(&mut diags, &map);
            return Ok(Outcome::Failed);
        };
        let text = map.file(id).text().to_string();
        let read = if extension(path).as_deref() == Some("xdc") {
            Constraints::parse_xdc(&text, id, &design, top, &mut diags)
        } else {
            Constraints::parse(&text, id, &mut diags)
        };
        constraints.merge(read, &mut diags);
    }
    constraints.merge_attrs(&design, top, &mut diags);
    constraints.check(&design, device, &mut diags);
    // Nothing this run writes may be a file it read; the files the export
    // names are checked again below, once their names are known.
    let read = ReadFiles::of_run(args, &map, &device.family);
    read.refuse_overwriting(&fpga_named_outputs(args, &device.family), &mut diags);
    // A pblock's slices become tiles from the fabric database, which only the
    // 7-series' does here; no other family has its slices named this way.
    if device.family != "xc7"
        && let Some(region) = constraints.site_regions.first()
    {
        diags.push(
            reticle::diag::Diagnostic::warning(format!(
                "pblock `{}` is not honoured: slices name sites only on a 7-series device, and \
                 `{}` is not one",
                region.name, device.name
            ))
            .with_code(reticle::fpga::xdc::XDC_NOT_HONOURED)
            .with_span(region.span),
        );
    }
    // An exception naming both ends of its paths is applied by the 7-series
    // flow alone, and an XDC's reading no longer says it is not: said here
    // for every other.
    if device.family != "xc7" {
        let both =
            |path: &reticle::fpga::constraints::PathSpec| path.from.is_some() && path.to.is_some();
        let first = constraints
            .false_paths
            .iter()
            .find(|p| both(p))
            .or_else(|| {
                constraints
                    .multicycle_paths
                    .iter()
                    .map(|m| &m.path)
                    .find(|p| both(p))
            })
            .or_else(|| {
                constraints
                    .max_delays
                    .iter()
                    .map(|d| &d.path)
                    .find(|p| both(p))
            });
        if let Some(path) = first {
            diags.push(
                reticle::diag::Diagnostic::warning(format!(
                    "a path exception with both `-from` and `-to` is not applied on `{}`: only \
                     the 7-series flow's timing tells the paths between two sets of cells from \
                     the rest (this is the first such constraint)",
                    device.name
                ))
                .with_code(reticle::fpga::xdc::XDC_NOT_HONOURED)
                .with_span(path.span),
            );
        }
    }
    // An output delay is timed by the 7-series flow alone: said here for
    // every other, where it would otherwise be read and change nothing.
    if device.family != "xc7"
        && let Some(delay) = constraints.output_delays.first()
    {
        diags.push(
            reticle::diag::Diagnostic::warning(format!(
                "`set_output_delay` is not honoured on `{}`: only the 7-series flow holds a pad \
                 to an output delay, so the paths to these pads are not held to one ({} such \
                 constraint(s))",
                device.name,
                constraints.output_delays.len()
            ))
            .with_code(reticle::fpga::xdc::XDC_NOT_HONOURED)
            .with_span(delay.span),
        );
    }
    if report(&mut diags, &map) {
        return Ok(Outcome::Failed);
    }

    let mut options = FpgaOptions {
        synth: synth_options(args.positionals()),
        verify_mapping: args
            .flag("verify")
            .then(reticle::synth::techmap::MapVerifyOptions::default),
        wide_muxes,
        ..FpgaOptions::default()
    };
    if let Some(text) = args.option("srl-min") {
        match text.parse::<u32>() {
            Ok(n) => options.srl_min_length = n,
            Err(_) => {
                return Ok(Outcome::Usage(format!(
                    "`--srl-min {text}` is not a number of flip-flops"
                )));
            }
        }
    }
    options.map.vivado_memories = vivado_memories && device.family == "xc7";
    options.vivado_synthesis = !synthesis_legacy(args)? && device.family == "xc7";
    // **The 7-series places a hard multiplier; no other backend here
    // does**, so for their bitstreams a multiply stays in lookup tables,
    // which are slower and correct. `fpga::trellis::dsp` says why for the
    // ECP5: it has no DSP site at all. The netlists this run also writes
    // follow the same mapping, so a design handed to nextpnr gets lookup
    // tables too; dropping `--bitstream` is what asks for the hard block.
    //
    // Until 2026-11-04 the 7-series was in the same sentence: no `USE_MULT`
    // bits in prjxray-db and no constant route for `CARRYINSEL`. Vivado
    // answered both; `fpga::xray::dsp` has the account.
    //
    // **This used to be `device.family == "xc7"`**, which left the ECP5
    // out, and the ECP5 is the family with no site: a multiply that
    // happened to fit — `18 x 18` into eighteen bits — mapped to a
    // `MULT18X18D`, was ignored by the placer, and stopped the flow at
    // the driverless check blaming the router. `fpga::trellis::dsp` has
    // that account.
    if args.option("bitstream").is_some() && device.family != "xc7" {
        options.map.infer_dsp = false;
        if !args.flag("quiet") && !device.dsps.is_empty() {
            eprintln!(
                "note: `--bitstream` keeps multiplies in lookup tables; this family's backend \
                 places no hard multiplier, and without `--bitstream` the exported netlist \
                 uses one"
            );
        }
    }
    let mut diags = Diagnostics::new();
    let flow = match synthesize_for(&mut design, top, device, &constraints, &options, &mut diags) {
        Ok(report) => report,
        Err(err) => {
            report(&mut diags, &map);
            eprintln!("error: {err}");
            return Ok(Outcome::Failed);
        }
    };
    let failed = report(&mut diags, &map);
    if args.flag("report") {
        eprint!("{}", flow.to_text());
    }
    // A mapping the flow could not prove equivalent is a warning; one it
    // disproved stops the run, because the netlist does not compute the
    // design and writing it out would be the worst of all outcomes.
    if let Some(equivalence) = &flow.mapping {
        if equivalence.wrong() {
            eprintln!("error: mapping: {}", equivalence.render());
            return Ok(Outcome::Failed);
        }
        if !equivalence.proved() {
            eprintln!("warning: mapping: {}", equivalence.render());
        } else if !args.flag("quiet") {
            eprintln!("note: mapping: {}", equivalence.render());
        }
    }
    if failed {
        return Ok(Outcome::Failed);
    }

    // Gowin has no outside place-and-route flow to hand the design to
    // here: the one way out is Reticle's own, straight to a `.fs`.
    if device.family == "gowin" {
        return Ok(gowin_fpga(args, &design, top, device, &constraints));
    }

    // Nor has UltraScale+: Reticle's own flow, straight to a `.bit`.
    if device.family == "uray" {
        return Ok(uray_fpga(args, &design, top, device, &constraints));
    }

    // Check the netlist against the device before writing it, so a file
    // nextpnr would reject never reaches the disk unnoticed.
    let problems = check_nextpnr_json(&design, top, device, &constraints);
    if !problems.is_empty() {
        for problem in &problems {
            eprintln!("error: {problem}");
        }
        return Ok(Outcome::Failed);
    }

    let dir = std::path::Path::new(args.option("output-dir").unwrap_or("."));
    let top_name = design.modules[top].name.as_str().to_string();

    // Which files to write is the one part of a family that is not data:
    // the open families go to nextpnr, the 7 series to Vivado. A family
    // with no route at all falls through to the nextpnr export, whose
    // error names it.
    let files: Vec<(std::path::PathBuf, String)>;
    let command: Vec<String>;
    match pnr_route(&device.family) {
        Some(PnrRoute::Vendor) => {
            let inputs = match export_vendor(&design, top, device, &constraints) {
                Ok(inputs) => inputs,
                Err(err) => {
                    eprintln!("error: {err}");
                    return Ok(Outcome::Failed);
                }
            };
            // The file names come from the export, not from `top_name`:
            // a module specialised by `--param` is called something like
            // `soc_top$CLK_DIV_868`, and the export flattens that into a
            // name a shell and a file system can both hold.
            let stem = inputs.stem;
            files = vec![
                (dir.join(format!("{stem}.v")), inputs.verilog),
                (dir.join(format!("{stem}.xdc")), inputs.xdc),
                (dir.join(format!("{stem}.tcl")), inputs.script),
            ];
            command = inputs.args;
        }
        _ => {
            let inputs = match export_nextpnr(&design, top, device, &constraints) {
                Ok(inputs) => inputs,
                Err(err) => {
                    eprintln!("error: {err}");
                    return Ok(Outcome::Failed);
                }
            };
            files = vec![
                (dir.join(format!("{top_name}.json")), inputs.json),
                (dir.join(&inputs.constraints_name), inputs.pcf_or_lpf),
            ];
            command = inputs.args;
        }
    }
    let mut diags = Diagnostics::new();
    let export_paths: Vec<&std::path::PathBuf> = files.iter().map(|(path, _)| path).collect();
    if read.refuse_overwriting(&export_paths, &mut diags) {
        report(&mut diags, &map);
        return Ok(Outcome::Failed);
    }
    for (path, text) in &files {
        if let Err(err) = std::fs::write(path, text) {
            eprintln!("error: cannot write `{}`: {err}", path.display());
            return Ok(Outcome::Failed);
        }
    }
    if let Some(path) = args.option("netlist")
        && let Err(message) = write_out(Some(path), &design.to_text())
    {
        eprintln!("error: {message}");
        return Ok(Outcome::Failed);
    }

    // A bitstream from Reticle's own place and route, which needs a chip
    // database the user supplies. Everything above this point is the same
    // flow every family takes, and both of these families *also* have an
    // outside route, which is why this is behind `--bitstream` rather
    // than a family check the way Gowin's is.
    if let Some(path) = args.option("bitstream") {
        // Logic left on a primitive's pin, said at its source rather than by
        // whichever step of place and route meets it first, without one.
        let mut unwired = reticle::fpga::unwired_pins(&design, top);
        if report(&mut unwired, &map) {
            return Ok(Outcome::Failed);
        }
        if reticle::fpga::icestorm::part(&device.name).is_some() {
            let mut period = Diagnostics::new();
            match write_ice40_bitstream(args, &design, top, device, &constraints, path, &mut period)
            {
                Ok(note) => {
                    if !args.flag("quiet") {
                        eprint!("{note}");
                    }
                    report(&mut period, &map);
                    return Ok(Outcome::Ok);
                }
                Err(message) => {
                    eprintln!("error: {message}");
                    return Ok(Outcome::Failed);
                }
            }
        }
        if device.family == "ecp5" {
            match write_ecp5_bitstream(args, &design, top, device, &constraints, path) {
                Ok(note) => {
                    if !args.flag("quiet") {
                        eprint!("{note}");
                    }
                    return Ok(Outcome::Ok);
                }
                Err(message) => {
                    eprintln!("error: {message}");
                    return Ok(Outcome::Failed);
                }
            }
        }
        let mut period = Diagnostics::new();
        let written =
            write_xc7_bitstream(args, &design, top, device, &constraints, path, &mut period);
        match written {
            Ok((note, unrouted)) => {
                if !args.flag("quiet") {
                    eprint!("{note}");
                }
                // A clock that misses its period is said after the build's own
                // account, where it is read, and `--quiet` keeps it: see
                // `fpga::period`.
                report(&mut period, &map);
                if let Some(message) = unrouted {
                    eprintln!("error: {message}");
                    return Ok(Outcome::Failed);
                }
            }
            Err(message) => {
                eprintln!("error: {message}");
                return Ok(Outcome::Failed);
            }
        }
    }

    if !args.flag("quiet") {
        let names: Vec<String> = files
            .iter()
            .map(|(path, _)| path.display().to_string())
            .collect();
        eprintln!("note: wrote {}", names.join(", "));
        eprintln!("note: place and route with: {}", command.join(" "));
    }
    Ok(Outcome::Ok)
}

/// The one IO standard the constraints ask for, if they ask for any.
///
/// Both chip-database flows configure every buffer for one standard,
/// because the bits are worked out per load (`XrayOptions::io_standard`,
/// `ApiculaOptions::io_standard`), so two standards in one design are a
/// refusal rather than a silent choice between them.
fn single_io_standard(constraints: &reticle::fpga::Constraints) -> Result<Option<String>, String> {
    let mut standards: Vec<&str> = constraints
        .pins
        .iter()
        .filter_map(|p| p.io.io_standard.as_deref())
        .collect();
    standards.sort_unstable();
    standards.dedup();
    match standards.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some((*one).to_owned())),
        many => Err(format!(
            "the constraints ask for {} io standards ({}); this flow configures one \
             standard for the whole design",
            many.len(),
            many.join(", ")
        )),
    }
}

/// The Gowin parts a device file describes, as Project Apicula names
/// them: `(device file name, database die, part number)`.
#[cfg(feature = "apicula")]
const GOWIN_PARTS: &[(&str, &str, &str)] = &[("gw2a-18-pg256", "GW2A-18", "GW2A-LV18PG256C8/I7")];

/// `reticle fpga` for a Gowin device: the netlist if asked for, then a
/// `.fs` from Reticle's own place and route over Project Apicula's
/// database. There is no other way out for this family.
fn gowin_fpga(
    args: &Args,
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
    constraints: &reticle::fpga::Constraints,
) -> Outcome {
    if let Some(path) = args.option("netlist")
        && let Err(message) = write_out(Some(path), &design.to_text())
    {
        eprintln!("error: {message}");
        return Outcome::Failed;
    }
    let Some(path) = args.option("bitstream") else {
        eprintln!(
            "error: family `gowin` has no outside place-and-route flow here; pass \
             --bitstream <file.fs> to place, route and write it with Reticle's own"
        );
        return Outcome::Failed;
    };
    match write_gowin_bitstream(args, design, top, device, constraints, path) {
        Ok(note) => {
            if !args.flag("quiet") {
                eprint!("{note}");
            }
            Outcome::Ok
        }
        Err(message) => {
            eprintln!("error: {message}");
            Outcome::Failed
        }
    }
}

/// A Gowin `.fs` without the feature that reads the database: the flow
/// is recognised, so the message can say what to rebuild.
#[cfg(not(feature = "apicula"))]
fn write_gowin_bitstream(
    _args: &Args,
    _design: &reticle::ir::Design,
    _top: reticle::ir::ModuleId,
    _device: &reticle::fpga::Device,
    _constraints: &reticle::fpga::Constraints,
    _path: &str,
) -> Result<String, String> {
    Err(
        "this build cannot read a Gowin chip database: the `apicula` feature is off. \
         It is off by default because it has a dependency (an xz decoder). Rebuild with \
         `cargo build --features cli,apicula`."
            .to_owned(),
    )
}

/// Writes a Gowin `.fs` from Project Apicula's database.
///
/// What is established about the bits this writes, and against what, is
/// in `docs/fpga-gowin.md`: the IO buffers, banks, unused IO, slice
/// defaults, LUT truth tables and pips each agree bit for bit with
/// `gowin_pack` on the same placement and routing. The placement and the
/// routing here are Reticle's own.
#[cfg(feature = "apicula")]
fn write_gowin_bitstream(
    args: &Args,
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
    constraints: &reticle::fpga::Constraints,
    path: &str,
) -> Result<String, String> {
    use std::collections::BTreeMap;

    use reticle::fpga::apicula::{ApiculaDatabase, ApiculaOptions};
    use reticle::fpga::bitstream;
    use reticle::fpga::place::place;
    use reticle::fpga::route::{RouteOptions, route};
    use reticle::fpga::xray::GridRegion;
    use reticle::fpga::{Netlist, Routing};

    let Some(&(_, die, part)) = GOWIN_PARTS.iter().find(|(name, _, _)| *name == device.name) else {
        return Err(format!(
            "no Project Apicula part is known for device `{}`",
            device.name
        ));
    };
    let root = datadir::APICULA
        .locate(args.option("chipdb"), args.flag("offline"))
        .map_err(|err| format!("`--bitstream` needs a chip database: {err}"))?;
    let root = root.to_string_lossy().into_owned();
    let db = ApiculaDatabase::open(&root, die, &DiskFiles::for_sources(&[]))
        .map_err(|e| e.to_string())?;

    let mut options = ApiculaOptions::new().with_part(part);

    // Load the fabric around the constrained pins: the whole die is eight
    // million pips, which routes, but slowly and for nothing. The pin map
    // and the banks do not depend on the region, so a one-tile load finds
    // both.
    let probe = db
        .load(&options.clone().with_region(GridRegion::new(0, 0, 0, 0)))
        .map_err(|e| e.to_string())?;
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    // A bank has one supply and so one standard: every constrained pin in
    // it has to ask for the same one, as `gowin_pack` also insists.
    let mut per_bank: BTreeMap<i64, (String, String)> = BTreeMap::new();
    for pin in &constraints.pins {
        let Some(site) = probe.arch.site_of_pin(&pin.pin) else {
            continue;
        };
        let Some(((x, y), bel)) = site.split_once('/').and_then(|(tile, bel)| {
            let (x, y) = tile.strip_prefix('X')?.split_once('Y')?;
            Some(((x.parse::<u32>().ok()?, y.parse::<u32>().ok()?), bel))
        }) else {
            continue;
        };
        if let (Some(standard), Some(io)) = (&pin.io.io_standard, probe.periphery.io((x, y), bel)) {
            match per_bank.get(&io.bank) {
                Some((other, first)) if other != standard => {
                    return Err(format!(
                        "pins {first} and {} are both in bank {} and ask for {other} and \
                         {standard}; a bank has one supply, so one IO standard",
                        pin.pin, io.bank
                    ));
                }
                Some(_) => {}
                None => {
                    per_bank.insert(io.bank, (standard.clone(), pin.pin.clone()));
                }
            }
        }
        bounds = Some(match bounds {
            None => (x, y, x, y),
            Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
        });
    }
    let Some((x0, y0, x1, y1)) = bounds else {
        return Err(
            "no constrained pin names a ball this part has, so there is nowhere to load the \
             fabric around"
                .to_owned(),
        );
    };
    let (cols, rows) = (probe.stats.cols, probe.stats.rows);
    let margin = 4;
    options.region = Some(GridRegion::new(
        x0.saturating_sub(margin),
        y0.saturating_sub(margin),
        (x1 + margin).min(cols.saturating_sub(1)),
        (y1 + margin).min(rows.saturating_sub(1)),
    ));
    options.bank_io_standards = per_bank
        .iter()
        .map(|(bank, (standard, _))| (*bank, standard.clone()))
        .collect();
    let fabric = db.load(&options).map_err(|e| e.to_string())?;
    if let Some(idcode) = device.idcode {
        fabric.check_idcode(idcode).map_err(|e| e.to_string())?;
    }

    let mut laps = Laps::new(args.flag("timing"));
    let graph = fabric.arch.build_graph();
    let netlist = Netlist::build(design, top, device, &graph).map_err(|e| e.to_string())?;
    laps.lap("build the graph and the netlist");
    // No seed chooses the placement: see `apicula::place_options`.
    let mut placing = place_options(args)?;
    family_placement(args, &mut placing, &reticle::fpga::apicula::place_options());
    let (placement, place_report) =
        place(&netlist, &fabric.arch, &graph, constraints, &placing).map_err(|e| e.to_string())?;
    laps.lap("place");
    if args.flag("report") {
        eprint!("{}", place_report.to_text());
    }
    // A route that fails stops here: unlike the 7-series writer, which
    // writes a partial file to look at, a Gowin `.fs` is meant to be
    // loaded, and a half-routed one should not exist to be loaded.
    let (routing, routed): (Routing, usize) =
        match route(&netlist, &graph, &placement, &RouteOptions::default()) {
            Ok((routing, report)) => {
                laps.lap("route");
                if args.flag("report") {
                    eprint!("{}", report.to_text());
                }
                (routing, report.signals)
            }
            Err(e) => return Err(format!("the design does not route: {e}")),
        };

    let tiles = bitstream::generate(
        design,
        top,
        &fabric.arch,
        &graph,
        &netlist,
        &placement,
        &routing,
    )
    .map_err(|e| e.to_string())?;
    let bits: Vec<((u32, u32), Vec<reticle::fpga::arch::ConfigBit>)> = tiles
        .used_tiles()
        .into_iter()
        .map(|(format, bits)| (format.tile, bits))
        .collect();
    let used: BTreeMap<((u32, u32), String), String> = (0..graph.sites.len())
        .filter_map(|site| {
            let instance = placement.instance_at(site)?;
            let at = &graph.sites[site];
            Some((
                (at.tile, at.bel.clone()),
                netlist.instances[instance].primitive.clone(),
            ))
        })
        .collect();
    let io_banks: Vec<String> =
        fabric
            .periphery
            .banks
            .iter()
            .filter(|bank| {
                fabric.periphery.ios.iter().any(|io| {
                    io.bank == bank.number && used.contains_key(&(io.tile, io.bel.clone()))
                })
            })
            .map(|bank| format!("bank {} at {}", bank.number, bank.standard))
            .collect();
    let stream = fabric.stream(&bits, &used).map_err(|e| e.to_string())?;
    let text = stream.to_text();
    std::fs::write(path, &text).map_err(|e| format!("cannot write `{path}`: {e}"))?;

    Ok(format!(
        "note: wrote {path}, {} byte(s), {} configuration bit(s) set, {} of {} signal(s) \
         routed, IO in {}\n\
         note: one design from this flow, a lookup table between two pins, has run on a \
         Tang Primer 20K and been watched working; nothing clocked routes yet. See \
         docs/fpga-gowin.md.\n",
        text.len(),
        stream.bitmap.count_ones(),
        routed,
        netlist.signals.len(),
        io_banks.join(", "),
    ))
}

/// The Lattice ECP5 parts a device file describes, as Project Trellis
/// names them, with the package its `iodb.json` spells and the speed grade
/// that goes into the file's metadata string:
/// `(device file name, database part, database package, speed)`.
const ECP5_PARTS: &[(&str, &str, &str, &str)] =
    &[("ecp5-12f-CABGA256", "LFE5U-12F", "CABGA256", "8")];

/// `reticle fpga --bitstream` for a Lattice ECP5: place, route and write a
/// `.bit` from Project Trellis' database.
///
/// **What this can build is a clocked design.** The whole die's
/// interconnect is loaded — 1.1 million wires and 8.3 million pips, in
/// under a second and about 350 MiB, so there is no region option here
/// where the 7 series needs one — along with every logic tile's lookup
/// tables and flip-flops, the pads of the top and right edges, and the
/// sixteen global clock networks. `docs/fpga-trellis.md` says what has been
/// on a part and what was checked about it.
///
/// Four things are refused rather than approximated, and each of them
/// writes nothing: a clock that did not arrive on a global network, a bit an
/// arc needs clear that something else has set, a set bit no feature of the
/// database accounts for, and a bitstream whose bits select connections the
/// router did not choose. All four are failures a part would accept with
/// `DONE` high, which is why they are checked here and not left to a test.
///
/// Unlike Gowin this is not the family's only route out: `reticle fpga`
/// without `--bitstream` still exports a netlist and an `.lpf` for
/// nextpnr, which is a complete flow. This is the from-scratch one.
/// A wall-clock stopwatch for `--timing`, which prints one line per stage
/// of a bitstream flow to stderr.
///
/// It exists because "the flow is slow" is not a finding and "the routing
/// graph is 43% of a build that places nothing" is. Nothing in the library
/// reads it and no test may assert on what it prints: a slower machine
/// prints larger numbers and that is all it means.
struct Laps {
    on: bool,
    started: std::time::Instant,
    last: std::time::Instant,
}

impl Laps {
    /// A stopwatch that prints only when `on`.
    fn new(on: bool) -> Laps {
        let now = std::time::Instant::now();
        Laps {
            on,
            started: now,
            last: now,
        }
    }

    /// Prints the time since the previous lap, under `name`.
    fn lap(&mut self, name: &str) {
        let now = std::time::Instant::now();
        if self.on {
            eprintln!(
                "timing: {name:<24} {:>9.3} s   (total {:>9.3} s)",
                now.duration_since(self.last).as_secs_f64(),
                now.duration_since(self.started).as_secs_f64()
            );
        }
        self.last = now;
    }
}

/// Prints one routing iteration for `--timing` as it finishes, with the
/// time since the process started: a route of many minutes otherwise says
/// nothing until it is over.
fn print_iteration(iteration: &reticle::fpga::route::Iteration) {
    eprintln!(
        "timing:   route pass {:>3}: {} node(s) overused ({} in all), {} pip(s), {} signal(s) \
         rerouted visiting {} node(s), at {:.1} s",
        iteration.index,
        iteration.overused_nodes,
        iteration.total_overuse,
        iteration.pips,
        iteration.rerouted,
        iteration.visited,
        process_started().elapsed().as_secs_f64()
    );
}

/// When the process started, near enough: the first call fixes it, and
/// `main` makes that call.
fn process_started() -> std::time::Instant {
    static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *STARTED.get_or_init(std::time::Instant::now)
}

/// The placer's settings from `--place-*`, shared by every backend that
/// places: a flag one writer reads and another ignores builds the same
/// placement whatever it is given, and says nothing.
/// `--route-passes`: the most passes a 7-series route makes.
fn route_passes(args: &Args) -> Result<u32, String> {
    match args.option("route-passes") {
        None => Ok(reticle::fpga::xray::ROUTE_PASSES),
        Some(text) => match text.parse::<u32>() {
            Ok(n) if n > 0 => Ok(n),
            _ => Err(format!(
                "`--route-passes` wants a whole number of one or more, not `{text}`"
            )),
        },
    }
}

/// `--pair-tables`: which lookup tables a 7-series build pairs, given the
/// lookup-table sites of the region it loaded and the delay model it times
/// with. Under the fitted model both `related` and `shared` leave the longest
/// chains alone (`xray::SPARE_DEEP_PERCENT`) and pair only while the tables
/// would fill more than three quarters of the sites.
///
/// That last is what Vivado does with the same netlist. Given a pair's two
/// halves as two cells, it puts each in its own slice beside the flip-flop
/// it feeds; paired, the two flip-flops of `sad`'s and `esad`'s counters,
/// with different resets, could not share the pair's slice, and one output
/// left it for the other's bypass input, 0.36 ns of wire and 0.26 of setup
/// on the latest path of the ADC clock. Over ten seeds under Vivado's timer
/// `sad`'s ADC clock went from 3.07 ns to 2.59 and `esad`'s from 2.89 to
/// 2.71, and the corpus's geometric mean against Vivado's own flow from
/// 1.110 to 1.089; a design that needs its pairs to fit still has them
/// (`docs/fpga-vivado-parity.md`, "The ADC clocks, placed").
fn pair_options(
    args: &Args,
    lut_sites: usize,
    model: reticle::fpga::xray::DelayModel,
) -> Result<reticle::fpga::xray::PairOptions, String> {
    let all = reticle::fpga::xray::PairOptions::default();
    match args.option("pair-tables") {
        Some("all") => Ok(all),
        mode @ (None | Some("related" | "shared")) => Ok(reticle::fpga::xray::PairOptions {
            min_shared: if mode == Some("shared") { 1 } else { 2 },
            spare_deep: (model == reticle::fpga::xray::DelayModel::Vivado)
                .then_some(reticle::fpga::xray::SPARE_DEEP_PERCENT),
            // Under the fitted model, only while the tables would fill more
            // than three quarters of the sites, as `needed`: see above.
            budget: (model == reticle::fpga::xray::DelayModel::Vivado).then_some(lut_sites / 4 * 3),
        }),
        Some("needed") => Ok(reticle::fpga::xray::PairOptions {
            budget: Some(lut_sites / 4 * 3),
            ..all
        }),
        Some(text) => Err(format!(
            "expected `related`, `shared`, `all` or `needed` for `--pair-tables`, got `{text}`"
        )),
    }
}

/// Check the CLI threshold and both timing policies. The packer's own
/// tests check the resulting truth tables. This test needs no database.
#[cfg(all(feature = "fpga", test))]
#[test]
fn shared_pairs_require_one_common_input_and_keep_the_depth_limit() {
    use reticle::fpga::xray::{DelayModel, PairOptions, SPARE_DEEP_PERCENT};
    let spec = spec_for(FPGA_USAGE);
    let args = Args::parse(&["--pair-tables".into(), "shared".into()], &spec).unwrap();
    let default = Args::parse(&[], &spec).unwrap();
    for model in [DelayModel::Vivado, DelayModel::Legacy] {
        let fitted = model == DelayModel::Vivado;
        let shared = pair_options(&args, 100, model).unwrap();
        assert_eq!(shared.min_shared, 1);
        assert_eq!(shared.budget, fitted.then_some(75));
        assert_eq!(shared.spare_deep, fitted.then_some(SPARE_DEEP_PERCENT));
        assert_eq!(
            pair_options(&default, 100, model).unwrap(),
            PairOptions {
                min_shared: 2,
                ..shared
            }
        );
    }
}

/// Makes the next placement one the seed chooses: a refinement that reads no
/// seed would place the same cells on the same sites again, so a retry with
/// the next seed anneals first (`Refine::Both`) where it did not.
fn seeded(options: &mut reticle::fpga::place::PlaceOptions) {
    use reticle::fpga::place::Refine;
    if matches!(
        options.refine,
        Refine::Descend | Refine::Wander | Refine::Sweep
    ) {
        options.refine = Refine::Both;
    }
}

/// `--route-attempts`: how many placements a 7-series build tries.
fn route_attempts(args: &Args) -> Result<u32, String> {
    match args.option("route-attempts") {
        None => Ok(2),
        Some(text) => match text.parse::<u32>() {
            Ok(n) if n > 0 => Ok(n),
            _ => Err(format!(
                "`--route-attempts` wants a whole number of one or more, not `{text}`"
            )),
        },
    }
}

fn place_options(args: &Args) -> Result<reticle::fpga::place::PlaceOptions, String> {
    let mut place_options = reticle::fpga::place::PlaceOptions::default();
    if let Some(text) = args.option("place-effort") {
        place_options.move_effort = text
            .parse::<usize>()
            .map_err(|_| format!("`--place-effort` wants a whole number, not `{text}`"))?;
    }
    if let Some(text) = args.option("place-round-effort") {
        place_options.round_effort =
            Some(text.parse::<usize>().map_err(|_| {
                format!("`--place-round-effort` wants a whole number, not `{text}`")
            })?);
    }
    if let Some(text) = args.option("place-seed") {
        place_options.seed = text
            .parse::<u64>()
            .map_err(|_| format!("`--place-seed` wants a whole number, not `{text}`"))?;
    }
    if let Some(text) = args.option("place-fixed-cooling") {
        let factor = text
            .parse::<f64>()
            .map_err(|_| format!("`--place-fixed-cooling` wants a number, not `{text}`"))?;
        if !(factor > 0.0 && factor < 1.0) {
            return Err(format!(
                "`--place-fixed-cooling` wants a factor in (0, 1), not `{text}`"
            ));
        }
        place_options.cooling = Some(factor);
    }
    if args.flag("place-wide-moves") {
        place_options.range_limit = false;
    }
    if args.flag("place-hot-start") {
        place_options.start_acceptance = None;
    }
    if let Some(text) = args.option("place-start-window") {
        let tiles = text
            .parse::<u32>()
            .map_err(|_| format!("`--place-start-window` wants a whole number, not `{text}`"))?;
        place_options.start_window = (tiles > 0).then_some(tiles);
    }
    if let Some(text) = args.option("place-start-acceptance") {
        let rate = text
            .parse::<f64>()
            .map_err(|_| format!("`--place-start-acceptance` wants a number, not `{text}`"))?;
        if !(rate > 0.0 && rate < 1.0) {
            return Err(format!(
                "`--place-start-acceptance` wants a fraction in (0, 1), not `{text}`"
            ));
        }
        place_options.start_acceptance = Some(rate);
    }
    place_options.global_always = match args.option("place-global") {
        None | Some("auto") => false,
        Some("always") => true,
        Some(other) => {
            return Err(format!(
                "`--place-global` takes `auto` or `always`, not `{other}`"
            ));
        }
    };
    if let Some(text) = args.option("place-reach") {
        place_options.reach = text.parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| {
            format!("`--place-reach` wants a whole number of one or more, not `{text}`")
        })?;
    }
    if let Some(text) = args.option("place-refine") {
        place_options.refine = match text {
            "anneal" => reticle::fpga::place::Refine::Anneal,
            "descend" => reticle::fpga::place::Refine::Descend,
            "both" => reticle::fpga::place::Refine::Both,
            "wander" => reticle::fpga::place::Refine::Wander,
            "sweep" => reticle::fpga::place::Refine::Sweep,
            other => {
                return Err(format!(
                    "`--place-refine` takes `sweep`, `anneal`, `both`, `descend` or `wander`, not `{other}`"
                ));
            }
        };
    }
    if let Some(text) = args.option("place-walks") {
        place_options.walks = text.parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| {
            format!("`--place-walks` wants a whole number of one or more, not `{text}`")
        })?;
    }
    place_options.displace = match args.option("place-displace") {
        None | Some("off") => false,
        Some("on") => true,
        Some(other) => {
            return Err(format!(
                "`--place-displace` takes `on` or `off`, not `{other}`"
            ));
        }
    };
    place_options.wander = match args.option("place-wander") {
        None | Some("on") => true,
        Some("off") => false,
        Some(other) => {
            return Err(format!(
                "`--place-wander` takes `on` or `off`, not `{other}`"
            ));
        }
    };
    Ok(place_options)
}

/// A family's own way of placing, `family`, for what the command line does
/// not name: every design placed globally or not (`--place-global`), and the
/// refinement with or without the threshold passes (`--place-wander`) and
/// with or without the block RAMs' start window
/// (`PlaceOptions::block_window`, which only the default refinement takes).
///
/// A refinement asked for by name keeps the passes' default unless
/// `--place-wander` says, so that `--place-global auto --place-refine anneal`
/// is the placement the family made before its own default was given, as on
/// the 7 series (`xray::PLACE_REFINE`).
fn family_placement(
    args: &Args,
    options: &mut reticle::fpga::place::PlaceOptions,
    family: &reticle::fpga::place::PlaceOptions,
) {
    if args.option("place-global").is_none() {
        options.global_always = family.global_always;
    }
    if args.option("place-refine").is_none() {
        options.refine = family.refine;
        options.block_window = family.block_window;
        if args.option("place-wander").is_none() {
            options.wander = family.wander;
        }
    }
}

/// Refuses a netlist in which something reads a signal nothing drives.
///
/// This is checked before placement because no later check sees it. The
/// router is only asked for the signals that have both a driver and a
/// sink, so a driverless one is skipped, the routing verifies, every set
/// bit of the bitstream decodes, and the arcs are exactly the arcs the
/// router chose — and the pin still reads a value the netlist never asked
/// for, a **one** on an ECP5 and a zero on the 7 series. The only number
/// that moved when `testdata/fpga/cynthion/bram_echo.v` read `ff` for all
/// 32768 of its bytes on a part was the second one in `routed N of M
/// signal(s)`, where it sat beside every signal nothing reads.
///
/// `Netlist::driverless` writes the sentences; this one decides they are
/// fatal and keeps the list short enough to read.
fn check_driverless(netlist: &reticle::fpga::place::Netlist) -> Result<(), String> {
    let problems = netlist.driverless();
    if problems.is_empty() {
        return Ok(());
    }
    const SHOWN: usize = 8;
    let more = problems.len().saturating_sub(SHOWN);
    let tail = if more > 0 {
        format!("; and {more} more")
    } else {
        String::new()
    };
    Err(format!(
        "nothing drives {} signal(s) that something reads, so nothing was written \
         (an unrouted input reads as a one on an ECP5 and a zero on the 7 series, \
         not as the value the netlist meant): {}{tail}",
        problems.len(),
        problems
            .iter()
            .take(SHOWN)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ")
    ))
}

/// `reticle fpga --bitstream` for an iCE40 on Project IceStorm's database:
/// pack the logic cells, place, route, configure, and write an icepack
/// stream (`.bin`), or the `.asc` text when the path ends in `.asc` — with
/// both checks the backend is held to before anything is written.
fn write_ice40_bitstream(
    args: &Args,
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
    constraints: &reticle::fpga::Constraints,
    path: &str,
    period: &mut Diagnostics,
) -> Result<String, String> {
    use reticle::fpga::icestorm::{self, IceFabric, db::ChipDb};

    let mut laps = Laps::new(args.flag("timing"));
    let Some(&icestorm::Part {
        die,
        package,
        timing: timing_name,
        ..
    }) = icestorm::part(&device.name)
    else {
        return Err(format!("no IceStorm part is known for `{}`", device.name));
    };
    let root = datadir::ICESTORM
        .locate(args.option("chipdb"), args.flag("offline"))
        .map_err(|err| format!("`--bitstream` needs a chip database: {err}"))?;
    let file = root.join(format!("chipdb-{die}.txt"));
    let text = std::fs::read_to_string(&file).map_err(|e| {
        format!(
            "cannot read `{}`: {e} (a copy fetched before the other iCE40 dice were taken has \
             only `chipdb-5k.txt`; `reticle fetch icestorm` completes it)",
            file.display()
        )
    })?;
    let db = ChipDb::parse(&text).map_err(|e| e.to_string())?;
    drop(text);
    laps.lap("read the database");
    let mut fabric = IceFabric::build(db, package).map_err(|e| e.to_string())?;
    // The timing figures beside the chip database, when they are there:
    // with them every build reports each clock's longest path, and is placed
    // and routed by them unless `--no-timing-driven` says otherwise, a period
    // or not: measured over the thirteen `testdata/fpga/ice40up` designs, 5 %
    // earlier for four times the time to pack, place and route (seconds, on
    // these). See `icestorm::timing` and docs/fpga-placement.md, "The other
    // fabrics". `--timing-driven` without the figures is refused, as before.
    let asked = timing_driven(args)?;
    let driven = asked != TimingDriven::Off;
    let timing_file = root.join(timing_name);
    if let Ok(text) = std::fs::read_to_string(&timing_file) {
        let mut timing = reticle::fpga::icestorm::timing::TimingDb::parse(&text)
            .map_err(|e| format!("`{}`: {e}", timing_file.display()))?;
        timing.lut_setup =
            reticle::fpga::icestorm::timing::TimingDb::lut_setup_for(&device.speed_grade);
        fabric.timing = Some(timing);
        fabric.timing_driven = driven;
    } else if asked == TimingDriven::On {
        return Err(format!(
            "`--timing-driven` needs the timing figures, `{}`, which are not there",
            timing_file.display()
        ));
    }
    let graph = fabric.arch.build_graph();
    laps.lap("build the graph");

    // Pack, place, route, configure, and the two checks; see
    // `reticle::fpga::icestorm::implement`.
    // No seed chooses the placement: see `icestorm::place_options`.
    let mut place_options = place_options(args)?;
    family_placement(args, &mut place_options, &icestorm::place_options());
    let built = icestorm::implement(
        design,
        top,
        device,
        constraints,
        &fabric,
        &graph,
        &place_options,
    )?;
    laps.lap("pack, place, route and check");
    if args.flag("report") {
        eprint!("{}", built.placement.to_text());
    }
    let image = &built.image;
    let report = &built.pack;
    let decoded = &built.decoded;
    let (pads, cells) = (built.pads, built.hard_cells);
    let bytes = if path.ends_with(".asc") {
        image.to_asc().into_bytes()
    } else {
        image.to_bin()
    };
    std::fs::write(path, &bytes).map_err(|e| format!("cannot write `{path}`: {e}"))?;
    laps.lap("check and write");
    let placed = built
        .usage
        .iter()
        .map(|(kind, used, total)| format!("{used}/{total} {kind}"))
        .collect::<Vec<_>>()
        .join(", ");
    let (signals, of, pips, wires) = built.routed;
    let rams = if built.rams + built.sprams == 0 {
        String::new()
    } else {
        format!(
            "note: {} block RAM(s), with {} set bit(s) of contents, and {} single-port RAM(s) \
             read back from the bits exactly as placed\n",
            built.rams, decoded.ram_bits, built.sprams
        )
    };
    let mut timing = String::new();
    if let Some(report) = &built.timing {
        // Each clock with a period held to it: see `fpga::period`. The
        // analysis finds each clock's longest path and not every late
        // endpoint, so the count is not said.
        let estimates: Vec<reticle::fpga::period::ClockEstimate> = report
            .clocks
            .iter()
            .filter_map(|clock| {
                let (name, period_ns) = clock.period.clone()?;
                Some(reticle::fpga::period::ClockEstimate {
                    span: constraints
                        .clocks
                        .iter()
                        .find(|c| c.name == name)
                        .map(|c| c.span),
                    clock: name,
                    period_ns,
                    estimate_ns: clock.delay_ps / 1000.0,
                    late_endpoints: None,
                    worst_endpoint: clock
                        .nets
                        .last()
                        .map(|(net, ps)| (format!("`{net}`"), ps / 1000.0)),
                })
            })
            .collect();
        period.append(&mut reticle::fpga::period::period_check(
            &estimates,
            if fabric.timing_driven {
                reticle::fpga::period::Driven::Yes
            } else {
                reticle::fpga::period::Driven::No
            },
            "the figures of IceStorm's timing file",
        ));
        for clock in &report.clocks {
            let (from, to) = (
                clock.nets.first().map_or("?", |n| n.0.as_str()),
                clock.nets.last().map_or("?", |n| n.0.as_str()),
            );
            timing.push_str(&format!(
                "note: clock {}: longest register-to-register path {:.2} ns, {:.2} MHz at most \
                 ({} nets, {from} to {to}){}\n",
                clock.clock,
                clock.delay_ps / 1000.0,
                clock.fmax_mhz,
                clock.nets.len(),
                if fabric.timing_driven {
                    ", placed and routed for time"
                } else {
                    ""
                }
            ));
        }
    }
    let dsps = if built.dsps == 0 {
        String::new()
    } else {
        format!(
            "note: {} DSP block(s) read back from the bits with exactly the parameters placed, \
             and the other {} with none\n",
            built.dsps,
            decoded.dsps.len().saturating_sub(built.dsps)
        )
    };
    Ok(format!(
        "note: wrote {path}, {} byte(s), {} configuration bit(s) set; {} logic cell(s) packed \
         ({} flip-flop(s) through their own table, {} feed-in and {} feed-out carry cell(s)), \
         {pads} IO block(s) and {cells} hard cell(s) configured, {placed}\n\
         note: routed {signals} of {of} signal(s) with {pips} pip(s) over {wires} wire(s), and \
         every sink was walked back to its driver\n\
         note: all {} set bit(s) decode back through the database into {} arc(s) and {} \
         function field(s), with 0 unexplained, and the arcs they select are exactly the {} \
         the router chose\n\
         {rams}\
         {dsps}\
         {timing}\
         note: load it with `reticle program --ice40 {path}`\n",
        bytes.len(),
        image.ones(),
        report.cells,
        report.pass_through,
        report.feed_in,
        report.feed_out,
        decoded.bits,
        decoded.arcs.len(),
        decoded.functions.len(),
        built.chosen,
    ))
}

fn write_ecp5_bitstream(
    args: &Args,
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
    constraints: &reticle::fpga::Constraints,
    path: &str,
) -> Result<String, String> {
    use reticle::fpga::trellis::{self, TrellisOptions};
    use reticle::fpga::{Netlist, Routing, bitstream, place, route};

    // A MULT18X18D instantiated in the source reaches here even with
    // inference off; refuse it by name before loading anything, the way
    // the 7-series flow refuses a DSP48E1. Without this the placer
    // ignores it and the driverless check blames the router.
    if let Some(message) = trellis::dsp_refusal(design, top) {
        return Err(message);
    }

    let mut laps = Laps::new(args.flag("timing"));

    let Some(&(_, part, package, speed)) =
        ECP5_PARTS.iter().find(|(name, ..)| *name == device.name)
    else {
        return Err(format!(
            "no Project Trellis part is known for device `{}`; this flow knows {}",
            device.name,
            ECP5_PARTS
                .iter()
                .map(|(name, ..)| *name)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    };
    let root = datadir::TRELLIS
        .locate(args.option("chipdb"), args.flag("offline"))
        .map_err(|err| format!("`--bitstream` needs a chip database: {err}"))?;
    let root = root.to_string_lossy().into_owned();
    let db = trellis::open(&DiskFiles::for_sources(&[]), &root, part).map_err(|e| e.to_string())?;
    laps.lap("read the database");

    let mut options = TrellisOptions::new();
    options.package = package.to_owned();
    if let Some(standard) = single_io_standard(constraints)? {
        options.io_standard = standard;
    }
    let fabric = db.load(&options).map_err(|e| e.to_string())?;
    laps.lap("expand the fabric");
    // The identifier before anything else: an LFE5U-12F and an LFE5U-25F
    // are the same die and differ only in it, so a bitstream built from
    // the wrong half of the database would configure the part and assert
    // DONE.
    if let Some(idcode) = device.idcode {
        fabric.check_idcode(idcode).map_err(|e| e.to_string())?;
    }

    let graph = fabric.arch.build_graph();
    laps.lap("build the graph");
    let netlist = Netlist::build(design, top, device, &graph).map_err(|e| e.to_string())?;
    check_driverless(&netlist)?;
    laps.lap("build the netlist");

    // No seed chooses the placement: see `trellis::place_options`.
    let mut place_options = place_options(args)?;
    family_placement(args, &mut place_options, &trellis::place_options());
    let (placement, place_report) =
        place::place(&netlist, &fabric.arch, &graph, constraints, &place_options)
            .map_err(|e| e.to_string())?;
    laps.lap("place");
    if args.flag("report") {
        eprint!("{}", place_report.to_text());
    }
    if args.flag("place-schedule") {
        eprint!("{}", place_report.schedule_text());
    }
    // The one knob this family needs: a flip-flop's clock mux offers the
    // global branch wires *and* seven ordinary interconnect wires, so the
    // shortest path from a pad to a clock pin is through data wires. See
    // `TrellisFabric::clock_node_costs` for why steering the router is
    // sound and why nothing but a clock can follow the steer.
    let route_options = route::RouteOptions {
        node_base: fabric.clock_node_costs(&graph, trellis::CLOCK_PREFERENCE),
        ..route::RouteOptions::default()
    };
    let (routing, route_report) =
        route::route(&netlist, &graph, &placement, &route_options).map_err(|e| e.to_string())?;
    laps.lap("route");
    if args.flag("report") {
        eprint!("{}", route_report.to_text());
    }
    // The router says it connected every sink; this walks each sink back
    // through the pips it was given and checks that it really did. A route
    // that occupies the right wires without joining them would otherwise
    // reach a part and do nothing.
    let problems = routing.verify(&netlist, &graph, &placement);
    laps.lap("verify the routing");
    if !problems.is_empty() {
        return Err(format!(
            "the routing does not implement the netlist, so nothing was written: {}",
            problems.join("; ")
        ));
    }
    let _ = &routing as &Routing;

    let mut tiles = bitstream::generate(
        design,
        top,
        &fabric.arch,
        &graph,
        &netlist,
        &placement,
        &routing,
    )
    .map_err(|e| e.to_string())?;
    laps.lap("generate the tiles");
    // Everything a pip owns is in `tiles` now. A pad's bits are not — they
    // are in tiles the bel does not own — and neither is a lookup table's
    // truth table, which depends on which of its inputs the router
    // reached. Both go in here, exactly as the 7-series flow adds its
    // clock enables.
    let pads = fabric
        .configure_io(design, top, &netlist, &placement, &graph, &mut tiles)
        .map_err(|e| e.to_string())?;
    let luts = fabric
        .configure_logic(design, top, &netlist, &placement, &graph, &mut tiles)
        .map_err(|e| e.to_string())?;
    let ffs = fabric
        .configure_registers(
            design, top, &netlist, &placement, &graph, &routing, &mut tiles,
        )
        .map_err(|e| e.to_string())?;
    // A carry cell is a slice in arithmetic mode: its two `INIT` words
    // are the propagate and the generate, its unused inputs are forced
    // high, and the bit that ungates its carry is the same bit as the pip
    // that carries its sum out of the slice. See
    // `TrellisFabric::configure_carry`.
    let carries = fabric
        .configure_carry(design, top, &netlist, &placement, &graph, &mut tiles)
        .map_err(|e| e.to_string())?;
    // A distributed RAM is three slices of one logic tile, and its mode and
    // its contents are the same `INIT` words a lookup table would use; see
    // `TrellisFabric::configure_lutram`.
    let rams = fabric
        .configure_lutram(design, top, &netlist, &placement, &graph, &mut tiles)
        .map_err(|e| e.to_string())?;
    // A block RAM is not a slice writ large: its settings are spread over
    // its own tile and the two east of it, and its *contents* are not in
    // the configuration memory at all — they arrive as their own commands
    // in the stream. See `TrellisFabric::configure_bram`.
    let brams = fabric
        .configure_bram(
            design, top, device, &netlist, &placement, &graph, &mut tiles,
        )
        .map_err(|e| e.to_string())?;
    if !brams.overlaps.is_empty() {
        return Err(format!(
            "{} pair(s) of block RAMs cannot both be used, so nothing was written: {}. The two \
             top data bits of each port of a block RAM are the same interconnect wires as the two \
             bottom bits of the block two columns east, so an 18-bit block sterilises its \
             eastern neighbour. Two ways out: narrow the memory's mode, or keep the blocks \
             apart. See docs/fpga-trellis.md",
            brams.overlaps.len(),
            brams.overlaps.join("; ")
        ));
    }
    // A clock that came through general routing routes, verifies and
    // configures, and its skew is nobody's model. Refusing is the only
    // thing that makes `clock_node_costs`' preference a guarantee.
    let clocks = fabric.clock_network_use(&netlist, &placement, &graph, &routing);
    laps.lap("configure the cells");
    if !clocks.off_network.is_empty() {
        return Err(format!(
            "{} of {} flip-flop(s) have a clock that did not arrive on a global clock network, so \
             nothing was written: {}. The route exists and the bitstream would configure it; what \
             it would not do is control skew. See docs/fpga-trellis.md",
            clocks.off_network.len(),
            ffs,
            clocks.off_network.join(", ")
        ));
    }
    if pads == 0 {
        return Err(
            "no pad was configured, so this bitstream would drive nothing. Every port the \
             design has needs a pin constraint naming a ball this package has on the top or \
             right edge"
                .to_owned(),
        );
    }

    let mut stream = fabric.stream(&tiles, speed).map_err(|e| e.to_string())?;
    // One initialisation block per block RAM, which `ecppack` writes even
    // when the contents are all zero.
    let blocks = brams.blocks.len();
    stream.bram = brams.blocks;
    laps.lap("assemble the bitstream");

    // Two checks on the finished image, both of them exact, both of them
    // there because a bitstream that configures the wrong thing loads and
    // asserts `DONE` just as well as one that does not.
    //
    // The first is what makes dropping a `!F<n>B<n>` — a bit a feature
    // wants *clear*, which cannot be written into a zeroed bitmap and can
    // only be checked — sound rather than merely convenient. See
    // `TrellisFabric::dropped_clear_bits`.
    let stolen = fabric.dropped_clear_bits(&graph, &routing, &tiles);
    if !stolen.is_empty() {
        return Err(format!(
            "{} bit(s) that an arc of this design needs clear have been set by something else, so \
             nothing was written:\n  {}",
            stolen.len(),
            stolen.join("\n  ")
        ));
    }

    // The second reads the image back through the same records that built
    // it and asks whether it selects the connections the router chose —
    // not "are the bits there" but "do the bits mean what they were meant
    // to". That is the check that notices a feature written into one tile
    // changing what another selects, in either direction.
    let decoded = db.decode(&stream.cram);
    laps.lap("decode it back");
    if decoded.unexplained > 0 {
        // Which ones, and not only how many: a count says a tile rule is
        // wrong and not which, and the bits are named in the tile's own
        // `F<frame>B<bit>` numbering so that one can be grepped for in
        // `bits.db` directly.
        let named: Vec<String> = decoded
            .leftovers
            .iter()
            .take(12)
            .map(|(ty, at, bit)| format!("{bit} of {ty} at (col {}, row {})", at.0, at.1))
            .collect();
        let rest = decoded.leftovers.len().saturating_sub(named.len());
        return Err(format!(
            "{} of this bitstream's {} set bit(s) belong to no feature the database names, so \
             nothing was written. A leftover bit is a bit this flow set for a reason Project \
             Trellis does not know, which is what a wrong tile rule looks like from the inside. \
             See docs/fpga-trellis.md\n  {}{}",
            decoded.unexplained,
            decoded.bits,
            named.join("\n  "),
            if rest > 0 {
                format!("\n  and {rest} more")
            } else {
                String::new()
            }
        ));
    }
    let (selected, unresolved) = db.resolved_arcs(&decoded);
    let mut chosen = fabric.routed_arcs(&graph, &routing);
    // A carry cell's `INJECT1_<n> = NO` is the *same bit* as the pip that
    // takes its sum out of the slice, so a decoding reports that pip
    // whether the router asked for it or not. Those arcs are accounted
    // for here by name rather than excused: everything else must still
    // match exactly. See `TrellisFabric::configure_carry`.
    chosen.extend(carries.sums.iter().cloned());
    if !unresolved.is_empty() || selected != chosen {
        let extra: Vec<String> = selected
            .difference(&chosen)
            .map(|((to, at), (from, _))| format!("X{}Y{} {to} <- {from} (not chosen)", at.0, at.1))
            .collect();
        let lost: Vec<String> = chosen
            .difference(&selected)
            .map(|((to, at), (from, _))| {
                format!("X{}Y{} {to} <- {from} (not selected)", at.0, at.1)
            })
            .collect();
        return Err(format!(
            "the bits of this bitstream do not select the connections the router chose, so \
             nothing was written; the router took {} arc(s) that cost bits and the bitstream says \
             {}:\n  {}",
            chosen.len(),
            selected.len(),
            unresolved
                .iter()
                .chain(extra.iter())
                .chain(lost.iter())
                .take(40)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n  ")
        ));
    }

    let bytes = stream.to_bytes(true);
    std::fs::write(path, &bytes).map_err(|e| format!("cannot write `{path}`: {e}"))?;
    laps.lap("check the arcs and write");

    // The denominator is the **die's**, and on an LFE5U-12F the die is an
    // LFE5U-25F's: `6183/24288 lut` on a part Lattice specifies at 12 144
    // reads as half empty when it is half full. So where the device file
    // knows the part number's own figure and it differs, both are printed.
    // `docs/fpga-trellis.md` has why they differ and `F0400` is the
    // warning for crossing the smaller one.
    let placed = place_report
        .usage
        .iter()
        .map(|(kind, used, total)| match device.specified_sites(kind) {
            Some(spec) if spec as usize != *total => {
                format!("{used}/{total} {kind} ({spec} specified)")
            }
            _ => format!("{used}/{total} {kind}"),
        })
        .collect::<Vec<_>>()
        .join(", ");
    // A design with no flip-flop can still be clocked: a block RAM reads
    // and writes on an edge, and this is the line that says its clock
    // reached a global network. Counting the pins the check examined rather
    // than the flip-flops is what makes it say so.
    let clock_pins: usize = clocks.networks.values().sum();
    let clocked = if clock_pins == 0 {
        "note: nothing in this design is clocked, so no global clock network was used\n".to_owned()
    } else {
        format!(
            "note: {ffs} flip-flop(s), {rams} distributed RAM(s) and {blocks} block RAM(s), every \
             clock pin on a global network: {}\n",
            clocks
                .networks
                .iter()
                .map(|(n, count)| format!("G_HPBX{n:02}00 to {count} of them"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    Ok(format!(
        "note: wrote {path}, {} byte(s) compressed, {} configuration bit(s) set, {pads} pad(s), \
         {luts} lookup table(s), {} carry cell(s), {ffs} flip-flop(s), {rams} distributed \
         RAM(s) and {blocks} block RAM(s) configured, {placed}\n\
         note: routed {} of {} signal(s) with {} pip(s) over {} wire(s), and every sink was \
         walked back to its driver\n\
         {clocked}\
         note: all {} set bit(s) decode back through the database into {} arc(s), {} field(s) \
         and {} word(s), with {} unexplained, and the arcs they select are exactly the {} the \
         router chose\n\
         note: for IDCODE {:#010x} ({part}-{speed}{package}); load it with \
         `reticle program --device <serial> {path}`\n",
        bytes.len(),
        stream.cram.count_ones(),
        carries.cells,
        route_report.signals,
        netlist.signals.len(),
        route_report.pips,
        route_report.nodes,
        decoded.bits,
        decoded.arcs.len(),
        decoded.enums.len(),
        decoded.words.len(),
        decoded.unexplained,
        chosen.len(),
        stream.idcode,
    ))
}

/// Whether the mapped design instantiates one of the device's global
/// clock buffers, which is what decides whether the loaded region has to
/// reach the column that holds them.
fn needs_global_buffer(
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
) -> bool {
    use reticle::fpga::BelRole;
    use reticle::ir::CellKind;
    let buffers: Vec<&str> = device
        .bels
        .iter()
        .filter(|b| {
            matches!(
                b.role,
                BelRole::GlobalBuffer | BelRole::HorizontalBuffer | BelRole::RegionalBuffer
            )
        })
        .map(|b| b.name.as_str())
        .collect();
    let module = &design.modules[top];
    if module.cells.iter().any(|(_, cell)| {
        matches!(&cell.kind, CellKind::Blackbox(name) if buffers.contains(&name.as_str()))
    }) {
        return true;
    }
    // An MMCM on its own, clocking something directly: its output's way to the
    // clock pin is the clock row's, so that has to be there too. A design with no
    // buffer and an MMCM's output on a flip-flop's clock did not route at all.
    let managers: Vec<reticle::ir::NetId> = module
        .cells
        .iter()
        .filter(|(_, cell)| {
            matches!(&cell.kind, CellKind::Blackbox(name)
                if device.bel_named(name.as_str()).is_some_and(|b| b.role == BelRole::Mmcm))
        })
        .flat_map(|(_, cell)| cell.outputs.iter().map(|(_, net)| *net))
        .collect();
    module.cells.iter().any(|(_, cell)| {
        let is_flop = matches!(&cell.kind, CellKind::Dff { .. })
            || matches!(&cell.kind, CellKind::Blackbox(name)
                if device.bel_named(name.as_str()).is_some_and(|b| b.role == BelRole::Ff));
        is_flop
            && ["clk", "C"].iter().any(|port| {
                cell.input(port)
                    .and_then(|e| module.exprs.get(e))
                    .and_then(reticle::ir::Expr::as_net)
                    .is_some_and(|net| managers.contains(&net))
            })
    })
}

/// Whether the mapped design instantiates one of the device's block RAMs,
/// which decides whether the loaded region has to reach a block RAM column.
fn needs_block_ram(
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
) -> bool {
    use reticle::ir::CellKind;
    design.modules[top].cells.iter().any(|(_, cell)| {
        matches!(&cell.kind, CellKind::Blackbox(name)
            if device.block_rams.iter().any(|b| b.name == name.as_str()))
    })
}

/// How many `DSP48E1`s the design holds.
fn count_dsps(design: &reticle::ir::Design, top: reticle::ir::ModuleId) -> usize {
    use reticle::ir::CellKind;
    design.modules[top]
        .cells
        .iter()
        .filter(|(_, cell)| {
            matches!(&cell.kind, CellKind::Blackbox(name)
                if name.as_str() == reticle::fpga::xray::DSP_PRIMITIVE)
        })
        .count()
}

/// True when the design holds one of the device's clock generators,
/// which on a 7-series part sit in a clock management tile that the
/// region around the pins need not reach.
fn needs_clock_manager(
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
) -> bool {
    use reticle::ir::CellKind;
    let plls: Vec<&str> = device
        .clock_resources
        .plls
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    design.modules[top].cells.iter().any(|(_, cell)| {
        matches!(&cell.kind, CellKind::Blackbox(name)
            if plls.contains(&name.as_str())
                || device.bel_named(name.as_str()).is_some_and(|b| b.role == reticle::fpga::BelRole::Pll))
    })
}

/// True when the mapped design instantiates a primitive of `role`, whose
/// sites are where they are and no nearer a pad: an MMCM beside the PLLs,
/// the XADC in the middle of the die.
fn needs_role(
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
    role: reticle::fpga::BelRole,
) -> bool {
    use reticle::ir::CellKind;
    design.modules[top].cells.iter().any(|(_, cell)| {
        matches!(&cell.kind, CellKind::Blackbox(name)
            if device.bel_named(name.as_str()).is_some_and(|b| b.role == role))
    })
}

/// Whether the design has a configuration primitive (`BSCANE2`, `ICAPE2`,
/// `STARTUPE2` and the rest), which are all in one tile of the die.
fn needs_config_site(
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
) -> bool {
    use reticle::fpga::BelRole::{Bscan, Capture, Dna, Efuse, FrameEcc, Icap, Startup, UsrAccess};
    [
        Bscan, Capture, Dna, Efuse, FrameEcc, Icap, Startup, UsrAccess,
    ]
    .into_iter()
    .any(|role| needs_role(design, top, device, role))
}

/// Writes a Xilinx 7-series `.bit` from a real chip database.
///
/// # Two designs written here have been loaded into a part
///
/// `examples/basys3/sw_led.v` — a lookup table and three pins — ran on a
/// Basys 3 on 2026-09-24 and was watched working. `examples/basys3/blink.v`
/// — a pad clock through a `BUFG` and the clock tree into twenty-six
/// flip-flops — was loaded the same day and watched blinking at the rate
/// it was written for.
///
/// For anything else, what this establishes is that the container is the
/// one UG470 describes, that its IDCODE is the one the device file and the
/// database agree on, and that every frame it writes is at an address the
/// part really has. It does not establish that the frames configure
/// anything, and the note it returns says so when the design is not
/// routed.
///
/// The database never comes from the library: it is read here, through
/// a `FileProvider`, from a directory the user named.
/// `reticle fpga` for the ZCU104: place, route and write a bitstream the
/// Linux FPGA manager loads. See `fpga::uray::zcu104` for what it rests on.
fn uray_fpga(
    args: &Args,
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
    constraints: &reticle::fpga::Constraints,
) -> Outcome {
    if let Some(path) = args.option("netlist")
        && let Err(message) = write_out(Some(path), &design.to_text())
    {
        eprintln!("error: {message}");
        return Outcome::Failed;
    }
    match write_uray_bitstream(args, design, top, device, constraints) {
        Ok(note) => {
            if !args.flag("quiet") {
                eprint!("{note}");
            }
            Outcome::Ok
        }
        Err(message) => {
            eprintln!("error: {message}");
            Outcome::Failed
        }
    }
}

fn write_uray_bitstream(
    args: &Args,
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
    constraints: &reticle::fpga::Constraints,
) -> Result<String, String> {
    use reticle::fpga::uray::zcu104::{ImplementOptions, ZcuDatabase, implement};

    // The options are the 7-series stream's; this family's writer has none.
    if let Some((name, _, _)) = constraints.bitstream_options.first() {
        return Err(format!(
            "the constraints set `{name}`, a 7-series `write_bitstream` option this family's \
             bitstream does not take"
        ));
    }

    let Some(path) = args.option("bitstream") else {
        return Err(
            "xczu7ev-ffvc1156 has no outside place-and-route flow: pass --bitstream <file>"
                .to_owned(),
        );
    };
    let Some(clock) = args.option("borrow-clock") else {
        return Err(
            "--borrow-clock <base.bit> is required: Reticle borrows the PYNQ base \
             overlay's clock network to bring PL_CLK0 into the fabric (see docs/fpga-uray.md)"
                .to_owned(),
        );
    };
    let oracle = std::fs::read(clock).map_err(|e| format!("cannot read `{clock}`: {e}"))?;
    let offline = args.flag("offline");
    let bits_root = datadir::PRJURAY
        .locate(None, offline)
        .map_err(|err| format!("`--bitstream` needs Project U-Ray's database: {err}"))?;
    let wiring_root = datadir::PRJURAY_2020
        .locate(None, offline)
        .map_err(|err| format!("`--bitstream` needs Project U-Ray's 2020 wiring: {err}"))?;
    let files = DiskFiles::for_sources(&[]);
    let db = ZcuDatabase::load(
        &files,
        &bits_root.to_string_lossy(),
        &wiring_root.to_string_lossy(),
    )
    .map_err(|e| e.to_string())?;
    let east = match args.option("east") {
        Some(text) => text
            .parse::<u32>()
            .map_err(|_| format!("`--east {text}` is not an interconnect column number"))?,
        None => reticle::fpga::uray::zcu104::DEFAULT_EAST,
    };
    let place = place_options(args)?;
    let written = implement(
        &db,
        design,
        top,
        device,
        constraints,
        &ImplementOptions {
            oracle: &oracle,
            place: &place,
            east,
            // Not by default: this router's model has no period to drive
            // toward. See `TimingDriven`.
            timing: timing_driven(args)? == TimingDriven::On,
            on_iteration: args.flag("timing").then_some(print_iteration as fn(&_)),
            pins_at_entry: args.flag("pins-at-entry"),
            endpoints: if args.option("timing-endpoints").is_some() {
                ENDPOINTS
            } else {
                0
            },
        },
    )?;
    if let Some(file) = args.option("timing-endpoints") {
        std::fs::write(file, &written.endpoints)
            .map_err(|e| format!("cannot write `{file}`: {e}"))?;
    }
    std::fs::write(path, &written.bit).map_err(|e| format!("cannot write `{path}`: {e}"))?;
    let bin = uray_bin_file(path);
    std::fs::write(&bin, &written.bin)
        .map_err(|e| format!("cannot write `{}`: {e}", bin.display()))?;
    let mut note = String::new();
    for line in &written.report {
        note.push_str(&format!("{line}\n"));
    }
    note.push_str(&format!(
        "wrote {path} and {}; load the .bin through /sys/class/fpga_manager\n",
        bin.display()
    ));
    Ok(note)
}

/// How many endpoints `--timing-endpoints` lists on UltraScale+, where
/// the model has no period to call one late.
const ENDPOINTS: usize = 200;

fn write_xc7_bitstream(
    args: &Args,
    design: &reticle::ir::Design,
    top: reticle::ir::ModuleId,
    device: &reticle::fpga::Device,
    constraints: &reticle::fpga::Constraints,
    path: &str,
    period: &mut Diagnostics,
) -> Result<(String, Option<String>), String> {
    use reticle::fpga::place::{place_keeping_rules, refine_bels};
    use reticle::fpga::route::{RouteOptions, route};
    use reticle::fpga::xc7::{self, BitHeader};
    use reticle::fpga::xray::{GridRegion, XrayDatabase, XrayOptions};
    use reticle::fpga::{Netlist, bitstream};

    let mut bit_options = xc7_bitstream_options(args, constraints)?;

    let root = datadir::PRJXRAY
        .locate(args.option("chipdb"), args.flag("offline"))
        .map_err(|err| format!("`--bitstream` needs a chip database: {err}"))?;
    let root = root.to_string_lossy().into_owned();

    let files = DiskFiles::for_sources(&[]);
    // A `BUFR` the global network cannot stand in for gets its own site: see
    // `xray::regional`. Named before the fabric is loaded, which reads the name
    // to know whether to declare those sites.
    let regional_mode = match args.option("regional-clocks") {
        None | Some("auto") => reticle::fpga::xray::RegionalClocks::Auto,
        Some("on") => reticle::fpga::xray::RegionalClocks::On,
        Some(other) => {
            return Err(format!(
                "`--regional-clocks` takes `auto` or `on`, not `{other}`"
            ));
        }
    };
    let mut renamed = design.clone();
    reticle::fpga::xray::regional_buffers(&mut renamed, top, regional_mode);
    let design = &renamed;
    // A shift register's sites and wires, and a regional clock buffer's, for a
    // design that has one.
    let mut options = XrayOptions::new().for_design(design, top, device);
    if memories_legacy(args).map_err(|e| e.to_string())? {
        options.lutram = reticle::fpga::xray::LutRamModel::Legacy;
    }
    // A flip-flop's way through a lookup table: see `xray::thru`.
    options.route_throughs = route_throughs(args).map_err(|e| e.to_string())?;
    if let Some(text) = args.option("region") {
        let numbers: Result<Vec<u32>, _> = text.split(',').map(str::parse::<u32>).collect();
        match numbers {
            Ok(n) if n.len() == 4 => {
                options.region = Some(GridRegion::new(n[0], n[1], n[2], n[3]));
            }
            _ => return Err(format!("`--region {text}` is not `x0,y0,x1,y1`")),
        }
    }
    if let Some(text) = args.option("max-pips") {
        options.max_pips = text
            .parse::<usize>()
            .map_err(|_| format!("`--max-pips {text}` is not a count of pips"))?;
    }

    let mut laps = Laps::new(args.flag("timing"));
    let db =
        XrayDatabase::open(&files, &root, &device.name, &options).map_err(|e| e.to_string())?;
    laps.lap("open the database");

    // A pblock says where in slices; what is confined here is tiles, and only
    // the database knows which a slice is in.
    let resolved_regions;
    let constraints = if constraints.site_regions.is_empty() {
        constraints
    } else {
        let tiles = db.tiles(&files).map_err(|e| e.to_string())?;
        let mut owned = constraints.clone();
        let mut said = Diagnostics::new();
        owned.resolve_site_regions(
            |site| {
                tiles
                    .iter()
                    .find(|t| t.sites.iter().any(|(name, _)| name == site))
                    .map(|t| (t.grid_x, t.grid_y))
            },
            &mut said,
        );
        for diag in said.iter() {
            eprintln!("warning: {}", diag.message);
        }
        resolved_regions = owned;
        &resolved_regions
    };

    // Without an explicit region, load the fabric around the pins the
    // constraints name. The whole die does not fit; the loader would
    // refuse it with the numbers, which is not a useful default.
    if options.region.is_none() {
        let pins: Vec<String> = constraints.pins.iter().map(|p| p.pin.clone()).collect();
        options.region = db
            .region_for_pins(&files, &pins, 12)
            .map_err(|e| e.to_string())?;
        if options.region.is_none() {
            return Err(
                "no constrained pin names a site this database has, so there is nowhere to \
                 load the fabric around; pass --region x0,y0,x1,y1"
                    .to_owned(),
            );
        }
        // A region asked for by a pblock is no use if its fabric is not loaded.
        for region in &constraints.regions {
            if let Some(loaded) = options.region {
                options.region = Some(GridRegion::new(
                    loaded.x0.min(region.x0),
                    loaded.y0.min(region.y0),
                    loaded.x1.max(region.x1),
                    loaded.y1.max(region.y1),
                ));
            }
        }
        // A design with a global clock buffer needs the column that
        // holds one, which is nowhere near a pad. Grow the region to
        // reach the nearest, and only then: for a combinational design
        // it would triple the fabric for nothing.
        if let Some(region) = options.region
            && needs_global_buffer(design, top, device)
        {
            // A buffer's six controls arrive from the interconnect two
            // columns to its left and up to three rows below its tile
            // (`tileconn.json`: `CLK_BUFG_IMUX<n>_<k>` from the
            // `INT_INTERFACE_R` at `[-1, -k]`), so a `BUFGCE`'s enable or a
            // `BUFGMUX`'s select has no path unless those are loaded too.
            options.region = db
                .region_with_site_type(&files, region, "BUFGCTRL")
                .map_err(|e| e.to_string())?
                .map(|r| {
                    GridRegion::new(r.x0.saturating_sub(2), r.y0.saturating_sub(4), r.x1, r.y1)
                })
                .or(Some(region));
        }
        // A PLL lives in a clock management tile at the die's edge, in a
        // column of its own; grow to the nearest one for the same reason.
        if let Some(region) = options.region
            && needs_clock_manager(design, top, device)
        {
            options.region = db
                .region_with_site_type(&files, region, "PLLE2_ADV")
                .map_err(|e| e.to_string())?
                .or(Some(region));
        }
        // The configuration tile, and the interconnect its pins reach: its
        // `VFRAME` joins run from nine rows above it to eleven below and one
        // column right, its upper part, with `DNA_PORT`, is ten rows up, and
        // its lower, with thirteen of `USR_ACCESSE2`'s outputs, 21 down.
        if let Some(region) = options.region
            && needs_config_site(design, top, device)
        {
            options.region = db
                .region_with_site_type(&files, region, "BSCAN")
                .map_err(|e| e.to_string())?
                .map(|r| GridRegion::new(r.x0, r.y0.saturating_sub(21), r.x1 + 4, r.y1 + 34))
                .or(Some(region));
        }
        // And an MMCM, in the same tiles' lower quarter, and a regional clock
        // buffer, in a clock row or beside a bank.
        for (role, site_type) in [
            (reticle::fpga::BelRole::Mmcm, "MMCME2_ADV"),
            (reticle::fpga::BelRole::Sysmon, "XADC"),
            (reticle::fpga::BelRole::DciReset, "DCIRESET"),
            (reticle::fpga::BelRole::HorizontalBuffer, "BUFHCE"),
            (reticle::fpga::BelRole::RegionalBuffer, "BUFR"),
            (reticle::fpga::BelRole::IoClockBuffer, "BUFIO"),
            (reticle::fpga::BelRole::MultiRegionBuffer, "BUFMRCE"),
        ] {
            if let Some(region) = options.region
                && needs_role(design, top, device, role)
            {
                options.region = db
                    .region_with_site_type(&files, region, site_type)
                    .map_err(|e| e.to_string())?
                    // A `BUFMRCE` goes on through its row's `PHASER_IN`, which
                    // is rows away from its own tile, and a bank's clock tile.
                    .map(|r| {
                        if role == reticle::fpga::BelRole::MultiRegionBuffer {
                            GridRegion::new(r.x0, r.y0.saturating_sub(9), r.x1, r.y1 + 6)
                        } else if role == reticle::fpga::BelRole::Sysmon {
                            // The XADC's pins reach the interconnect up to two
                            // rows above its tile's own and three columns right
                            // (`MONITOR_IMUX<n>_<k>` for `k` to 2, by `VFRAME`
                            // and `INT_INTERFACE_L` to `INT_L`): without them
                            // a `CONVST` on `MONITOR_IMUX43_1` had no path, and
                            // the probe built a bitstream with it unrouted.
                            GridRegion::new(r.x0, r.y0.saturating_sub(2), r.x1 + 3, r.y1)
                        } else {
                            r
                        }
                    })
                    .or(Some(region));
            }
        }
        // A clock manager's outputs reach the interconnect across its whole
        // clock region, not only the region's `HCLK` row, so load every
        // clock region a manager sits in whole. Grown only to the manager's
        // site, the box can stop partway up its clock region and leave an
        // output — a generated clock, or `LOCKED` — with no wire to what
        // reads it (issue #17). See `region_with_full_clock_regions`.
        if let Some(region) = options.region
            && (needs_clock_manager(design, top, device)
                || needs_role(design, top, device, reticle::fpga::BelRole::Mmcm))
        {
            options.region = Some(
                db.region_with_full_clock_regions(&files, region)
                    .map_err(|e| e.to_string())?,
            );
        }
        // And a design with a block RAM needs a block RAM column, which
        // a pad's neighbourhood may not reach. The tile is five
        // interconnect rows tall and its own grid position is its lowest
        // row, so the region is grown a few rows past it as well.
        if let Some(region) = options.region
            && needs_block_ram(design, top, device)
        {
            options.region = db
                .region_with_site_type(&files, region, "RAMB18E1")
                .map_err(|e| e.to_string())?
                .map(|r| GridRegion::new(r.x0, r.y0.saturating_sub(6), r.x1 + 2, r.y1 + 6))
                .or(Some(region));
        }
        // And a design with `DSP48E1`s needs enough of a DSP column for them.
        // A tile holds two blocks and is five rows tall, with its own grid
        // position its lowest row; its interconnect is two columns to one
        // side, the left of a `DSP_R` and the right of a `DSP_L`.
        let dsps = count_dsps(design, top);
        if dsps > 0
            && let Some(region) = options.region
        {
            options.region = db
                // A few over: a cascade needs its blocks in one line.
                .region_with_sites(&files, region, reticle::fpga::xray::DSP_PRIMITIVE, dsps + 4)
                .map_err(|e| e.to_string())?
                .map(|r| {
                    GridRegion::new(
                        r.x0.saturating_sub(2),
                        r.y0.saturating_sub(6),
                        r.x1 + 2,
                        r.y1 + 6,
                    )
                })
                .or(Some(region));
        }
        // Last, because every growth above can move the rectangle into
        // another clock region: a clocked design needs the `HCLK` row of
        // every clock region it covers, or what is placed there cannot be
        // clocked from the network. See `region_with_clock_rows`.
        if let Some(region) = options.region
            && needs_global_buffer(design, top, device)
        {
            options.region = Some(
                db.region_with_clock_rows(&files, region)
                    .map_err(|e| e.to_string())?,
            );
        }
        // An input delay's controller is in the clock row, and its reset and
        // ready come by way of the IO logic one row above it and two below
        // (`tileconn.json`'s `HCLK_IOI3` joins), which the clock rows' own
        // tiles do not reach.
        if let Some(region) = options.region
            && (needs_role(design, top, device, reticle::fpga::BelRole::IoDelay)
                || needs_role(design, top, device, reticle::fpga::BelRole::IoDelayControl))
        {
            let rows = db
                .region_with_clock_rows(&files, region)
                .map_err(|e| e.to_string())?;
            options.region = Some(GridRegion::new(
                rows.x0,
                rows.y0.saturating_sub(3),
                rows.x1,
                rows.y1 + 3,
            ));
        }
    } else if let Some(region) = options.region
        && needs_global_buffer(design, top, device)
    {
        // A region given on the command line is taken as it is but for
        // this: a clock region it covers a part of is no use without its
        // clock row, since nothing placed in those rows can be clocked from
        // the network, and a build so cut placed everything and then routed
        // nothing. The rows are added, and said.
        let rows = db
            .region_with_clock_rows(&files, region)
            .map_err(|e| e.to_string())?;
        if rows != region {
            eprintln!(
                "note: `--region` {},{} to {},{} covers part of a clock region without its \
                 clock row; loading {},{} to {},{}, which has it",
                region.x0, region.y0, region.x1, region.y1, rows.x0, rows.y0, rows.x1, rows.y1
            );
            options.region = Some(rows);
        }
    }

    // The region is where the loader looks, and a design may be larger than
    // its pins' neighbourhood: so the fabric is loaded, the design is counted
    // against the sites that came with it, and a region too small for it is
    // grown and loaded again, up to the whole die. A `--region` on the command
    // line is taken as given. See `xray::sites_wanted`.
    let region_given = args.option("region").is_some();
    let mapped = design;
    let mut loads = 0usize;
    let (fabric, graph, design, netlist, packing, delays) = loop {
        loads += 1;
        let fabric = db.load(&files, &options).map_err(|e| e.to_string())?;
        laps.lap("load the fabric");

        // Refuse before writing anything if the database is for another die.
        if let Some(idcode) = device.idcode {
            fabric.check_idcode(idcode).map_err(|e| e.to_string())?;
        }

        // A `CARRY4`'s propagate inputs are the outputs of the lookup tables
        // beside it, so the mapped netlist is first given a lookup table for
        // every propagate bit that has none. See `xray::legalise_carries`.
        let mut design = mapped.clone();
        // With Vivado's synthesis, a constant generate is tied on the lane's
        // bypass input as Vivado ties it, and where that input is the carry in's,
        // goes on its propagate's own table where that table has room.
        let vivado_synthesis = !synthesis_legacy(args).map_err(|e| e.to_string())?;
        let carry_options = reticle::fpga::xray::CarryOptions {
            generates_on_their_tables: vivado_synthesis,
            generates_on_the_bypass: vivado_synthesis,
            buffers_on_a6: vivado_synthesis,
        };
        let packing =
            reticle::fpga::xray::legalise_carries_with(&mut design, top, device, &carry_options)?;
        laps.lap("legalise the carries");
        let mut graph = fabric.arch.build_graph();
        // A site whose interconnect the region's edge left outside is one no
        // signal can reach or leave: it is taken out of use before anything
        // is counted or placed. See `XrayDatabase::cut_tiles`.
        if let Some(region) = options.region {
            let cut = db.cut_tiles(&files, region).map_err(|e| e.to_string())?;
            reticle::fpga::xray::close_cut_sites(&mut graph, &cut);
        }
        laps.lap("build the graph");
        // Two functions of five inputs or fewer between them share a lookup
        // table, as `--pair-tables` says: by default only two that share two
        // inputs or more, and under the fitted model only while the tables would
        // fill more than three quarters of the sites. See `xray::pack_lut_pairs`.
        let lut_sites = graph
            .site_counts()
            .into_iter()
            .find(|(kind, _)| kind == "lut")
            .map_or(0, |(_, n)| n);
        let pairing = reticle::fpga::xray::pack_lut_pairs(
            &mut design,
            top,
            device,
            &pair_options(
                args,
                lut_sites,
                delay_model(args).map_err(|e| e.to_string())?,
            )?,
        )?;
        laps.lap("pair the lookup tables");
        // An input delay's controller in every clock region its delays are in, as
        // Vivado replicates it, and none where there are none. See `xray::idelay`.
        let delays =
            reticle::fpga::xray::io_delay_controllers(&mut design, top, device, &fabric, &graph)?;
        // And a `DCIRESET` nothing reads, which Vivado takes away.
        let dci_resets = reticle::fpga::xray::unread_dci_resets(&mut design.modules[top])?;

        let mut netlist =
            Netlist::build(&design, top, device, &graph).map_err(|e| e.to_string())?;
        // A block RAM's write enables and register clocks reach the site's pins
        // as Vivado wires them: see `XrayFabric::spread_block_ram_pins`.
        fabric.spread_block_ram_pins(&design, top, &mut netlist);
        laps.lap("build the netlist");

        // Does the design fit what was loaded, with room to route in?
        if !region_given && let Some(loaded) = options.region {
            // The tables are counted as if no two shared a site. How many
            // pair depends on how full the loaded region is (`pair_options`),
            // so a count taken after pairing moves with each load: the whole
            // H.264 decoder's 49 426 tables were 44 848 sites in the second
            // region loaded for it and 47 550 in the whole die, and it took
            // three loads to reach the die that this count asks for at once.
            let mut needed = netlist.kind_counts();
            for (kind, count) in &mut needed {
                if kind == "lut" {
                    *count += pairing.pairs;
                }
            }
            let fit = db
                .region_to_fit(&files, loaded, &graph, &needed, loads - 1)
                .map_err(|e| e.to_string())?;
            if let Some(fit) = fit {
                let (mut grown, kind, want, has) = (fit.region, fit.kind, fit.wanted, fit.had);
                // And the clock row of every clock region it now reaches.
                if needs_global_buffer(mapped, top, device) {
                    grown = db
                        .region_with_clock_rows(&files, grown)
                        .map_err(|e| e.to_string())?;
                }
                let whole = db.whole_die(&files).map_err(|e| e.to_string())?;
                eprintln!(
                    "note: the fabric loaded around the pins ({},{} to {},{}) has {has} `{kind}` \
                     site(s) and the design wants {want}, which is its own and room to route; \
                     loading {},{} to {},{}{}",
                    loaded.x0,
                    loaded.y0,
                    loaded.x1,
                    loaded.y1,
                    grown.x0,
                    grown.y0,
                    grown.x1,
                    grown.y1,
                    if grown == whole {
                        ", the whole die"
                    } else {
                        ""
                    }
                );
                options.region = Some(grown);
                continue;
            }
        }

        // Said now rather than with the rest: a design that then does not fit
        // stops in placement, and how many sites the pairing saved is what
        // that refusal should be read beside.
        eprint!("{}", pairing.to_text());
        if dci_resets > 0 {
            eprintln!("note: a `DCIRESET` whose `LOCKED` nothing reads was taken away");
        }
        if delays.replicated + delays.removed + delays.unread > 0 {
            eprintln!(
                "note: input delays: {} controller(s) replicated, {} taken away for want of a \
                 delay, {} delay(s) nothing reads taken away",
                delays.replicated, delays.removed, delays.unread
            );
        }
        break (fabric, graph, design, netlist, packing, delays);
    };
    // A refusal for want of sites says what was loaded and what the part has:
    // "the part has 45" was said of a region holding 45 of the part's 135
    // block RAMs, and read as the part's.
    let loaded_region = options.region;
    let no_sites = |error: &reticle::fpga::place::PlaceError| -> String {
        if let reticle::fpga::place::PlaceError::NoSites {
            kind,
            needed,
            available,
        } = error
            && let Some(region) = loaded_region
            && let Ok(reckoned) = db.sites_reckoned(&files, region, &graph, kind)
            && reckoned > *available
        {
            return format!(
                "the design needs {needed} `{kind}` site(s) and the loaded region ({},{} to \
                 {},{}) has {available} of the part's {reckoned}{}",
                region.x0,
                region.y0,
                region.x1,
                region.y1,
                if region_given {
                    "; a `--region` is taken as it is given, so widen it or leave it out"
                } else {
                    ""
                }
            );
        }
        error.to_string()
    };
    let design = &design;
    let mut netlist = netlist;
    check_driverless(&netlist)?;
    reticle::fpga::xray::check_regional_wiring(&netlist)?;
    reticle::fpga::xray::check_serdes_wiring(&netlist)?;
    reticle::fpga::xray::check_single_pad_registers(&netlist, &fabric.arch, &graph)?;
    // A carry generate left on its lane's bypass input is a signal nothing
    // drives from here on, so that the placer keeps the input for it, and is
    // tied after routing. See `xray::tie_bypass_generates`.
    reticle::fpga::xray::tie_bypass_generates(design, top, &mut netlist);
    // And so is a flip-flop's constant data, tied on the same input: see
    // `xray::ffdata`.
    reticle::fpga::xray::tie_flip_flop_data(&mut netlist);
    let mut options = place_options(args)?;
    // This fabric's anneal effort, unless the command line names one:
    // see `xray::PLACE_EFFORT`.
    if args.option("place-effort").is_none() {
        options.move_effort = reticle::fpga::xray::PLACE_EFFORT;
    }
    // An anneal that has stopped improving stops: see
    // `xray::PLACE_FLAT_STEPS`.
    options.flat_steps = reticle::fpga::xray::PLACE_FLAT_STEPS;
    options.flat_fraction = reticle::fpga::xray::PLACE_FLAT_FRACTION;
    // Every design placed globally, then refined by a walk that reads no seed,
    // its macros displacing the cells in their way: see `xray::PLACE_REFINE`,
    // `xray::PLACE_WALKS` and `xray::PLACE_DISPLACE`.
    if args.option("place-global").is_none() {
        options.global_always = true;
    }
    // A refinement asked for by name makes one walk unless told otherwise,
    // so that `--place-refine anneal` is the placement it always was.
    if args.option("place-refine").is_none() {
        options.refine = reticle::fpga::xray::PLACE_REFINE;
        if args.option("place-walks").is_none() {
            options.walks = reticle::fpga::xray::PLACE_WALKS;
        }
        if args.option("place-displace").is_none() {
            options.displace = reticle::fpga::xray::PLACE_DISPLACE;
        }
    }
    // A pad's global buffer goes where the pad's own road reaches: see
    // `PlaceOptions::clock_roads`.
    options.clock_roads = fabric.clock_roads(&graph);
    // Each clock region carries twelve clocks: see
    // `PlaceOptions::clock_region_lines`.
    options.clock_regions = fabric.clock_regions();
    options.clock_region_lines = reticle::fpga::xray::CLOCK_REGION_LINES;
    // A regional clock's buffer and loads stay in its region: see
    // `PlaceOptions::regional_sites`.
    options.regional_sites = fabric.regional_sites(&graph);
    // A distributed RAM's registered outputs in its slice, as Vivado packs
    // them; not under `--memories legacy`. See `PlaceOptions::memory_packing`.
    options.memory_packing = !memories_legacy(args).map_err(|e| e.to_string())?;
    // A flip-flop may take its data through a lookup table no cell needs, and
    // the placer counts on it: see `xray::thru` and `PlaceOptions::route_throughs`.
    options.route_throughs = fabric.route_throughs(design, top, &netlist, &graph);
    // `--timing-driven`: the placement weighs each signal by how critical
    // its estimated delay is in its clock's domain. See `xray::timing`.
    let delay_model = delay_model(args).map_err(|e| e.to_string())?;
    // And the grade it times at: see `speed_grade`.
    let grade = speed_grade(device, delay_model)?;
    // Some of the anneal's moves drawn toward a cell's connections, with the
    // fitted model: see `PlaceOptions::median_moves`. The Husky's measured
    // builds pass `--delay-model legacy`, and are placed as they were.
    options.median_moves = delay_model == reticle::fpga::xray::DelayModel::Vivado;
    // And the placement ends on its best round, not its last, when asked:
    // see `PlaceOptions::best_round`.
    options.best_round = match args.option("place-rounds") {
        None | Some("last") => false,
        Some("best") => true,
        Some("focus") => {
            options.focus_rounds = 3;
            true
        }
        Some(other) => {
            return Err(format!(
                "unknown `--place-rounds` value `{other}`, expected `last`, `best` or `focus`"
            ));
        }
    };
    // Every build with a clock's period is timed after its route, and one
    // that misses is warned of (`fpga::period`): a placement made without
    // regard to time can miss a fast clock on the part while every other
    // check passes, and did (`docs/card-bench.md`, December 2026). So a
    // build with a period is placed and routed for it by default too, and
    // `--no-timing-driven` keeps the same timing aside, `analysis`, where it
    // changes nothing the placer and the router do: the build of before.
    // `--timing-driven` drives a design with no period as well, as it
    // always has. See `TimingDriven`.
    let asked = timing_driven(args)?;
    let mut analysis: Option<reticle::fpga::place::PlaceTiming> = None;
    let (mut timing, names) =
        reticle::fpga::xray::place_timing(design, top, &netlist, constraints, delay_model, grade);
    let has_period = timing.periods.iter().any(|p| *p > 0.0);
    let timing_driven = asked.resolve(has_period);
    if asked == TimingDriven::Default && timing_driven {
        eprintln!(
            "note: placed and routed for time, the default for a design with a clock's period; \
             `--no-timing-driven` builds without regard to it, quicker (docs/fpga.md, \
             'Timing after routing')"
        );
    }
    let domains = if timing_driven || has_period {
        // When the clock reaches each site, with the fitted model: see
        // `PlaceTiming::clock`.
        if delay_model == reticle::fpga::xray::DelayModel::Vivado {
            timing.clock =
                reticle::fpga::xray::clock_arrival(&fabric.part.name, grade, &fabric.arch, &graph);
            // And each site's clock region, where the clock's arrival was
            // measured: a path between two is charged the pessimism Vivado's
            // timer keeps on it (`PlaceTiming::region_margin`).
            if !timing.clock.is_empty() && !options.clock_regions.is_empty() {
                let width = fabric.arch.width;
                timing.clock_region = graph
                    .sites
                    .iter()
                    .map(|site| {
                        let (x, y) = site.tile;
                        options
                            .clock_regions
                            .get((y * width + x) as usize)
                            .copied()
                            .unwrap_or(reticle::fpga::place::NO_CLOCK_REGION)
                    })
                    .collect();
            }
            // And when a register launches on each site, which the placement's
            // rounds time it by: see `PlaceTiming::bel_launch`.
            timing.bel_launch = reticle::fpga::xray::bel_launch(delay_model, grade, &graph);
            eprintln!(
                "note: timed at speed grade {} ({})",
                grade.name(),
                if args.option("speed-grade").is_some() {
                    "--speed-grade"
                } else {
                    "the device's"
                }
            );
        }
        // The clocks one clock manager makes, whose paths between each other
        // are timed against their edges: see `PlaceTiming::related`.
        let by_edges: Vec<&reticle::fpga::place::ClockRelation> = timing
            .related
            .iter()
            .filter(|r| {
                !timing
                    .excepted
                    .iter()
                    .any(|e| e.launch == r.launch && e.capture == r.capture)
            })
            .collect();
        // The two edges of one clock apart from two clocks of one manager:
        // see `PlaceTiming::other_edge`.
        for (edges, what) in [
            (
                false,
                "clocks of one clock manager, timed across from edge to next edge",
            ),
            (
                true,
                "the two edges of one clock, timed across from one edge to the other",
            ),
        ] {
            let pairs: Vec<String> = by_edges
                .iter()
                .filter(|r| timing.edges_of_one_clock(r.launch, r.capture) == edges)
                .map(|r| {
                    format!(
                        "{} to {} {:.3} ns",
                        names.get(r.launch).map_or("?", String::as_str),
                        names.get(r.capture).map_or("?", String::as_str),
                        r.setup
                    )
                })
                .collect();
            if !pairs.is_empty() {
                eprintln!("note: {what}: {}", pairs.join(", "));
            }
        }
        // A path constraint that changes nothing, or less than it says, is
        // said: see `xray::unapplied_exceptions`. One naming both ends is
        // said by an XDC's own reading already.
        for unapplied in reticle::fpga::xray::unapplied_exceptions(&netlist, constraints, &timing) {
            eprintln!("warning: {}", unapplied.message);
        }
        // An output delay that holds nothing is said too, and what the ones
        // that do hold are made of: see `xray::output_delay_checks`.
        for unapplied in
            reticle::fpga::xray::unapplied_output_delays(&netlist, constraints, &timing, &names)
        {
            eprintln!("warning: {unapplied}");
        }
        for remark in reticle::fpga::xray::output_delay_clocks(&netlist, &timing) {
            eprintln!("warning: {remark}");
        }
        let held = timing.output_delay.iter().filter(|d| d.is_finite()).count();
        if held > 0 {
            eprintln!(
                "note: output delays: {held} pad(s) held to be settled before an edge of their \
                 clock at the device outside. A pad's arrival is counted from the clock's edge \
                 at the clock's own pad: the clock's way in to a register, one figure a speed \
                 grade and not this design's own clock route; the register's clock to output; \
                 the cells and routes to the pad; and the output buffer, one figure whatever \
                 the pad's standard, drive and slew. Hold at the device outside is not checked \
                 (docs/timing.md, 'Output delays')"
            );
        }
        // An exception between clocks that names no clock of the design is
        // one that changes nothing, which its writer did not mean.
        for (written, _) in reticle::fpga::xray::unnamed_clocks(&netlist, constraints, &names) {
            eprintln!(
                "warning: an exception between clocks names {written}, and no clock that \
                 times anything here answers to that: it changes nothing (the clocks are: {})",
                names.join(", ")
            );
        }
        // And those a constraint between clocks says otherwise of: see
        // `PlaceTiming::excepted`.
        let name_of = |d: usize| names.get(d).map_or("?", String::as_str);
        let cut: Vec<String> = timing
            .excepted
            .iter()
            .filter(|e| e.setup.is_none())
            .map(|e| format!("{} to {}", name_of(e.launch), name_of(e.capture)))
            .collect();
        if !cut.is_empty() {
            eprintln!(
                "note: clocks of one clock manager, not timed across by a constraint: {}",
                cut.join(", ")
            );
        }
        let given: Vec<String> = timing
            .excepted
            .iter()
            .filter_map(|e| {
                Some(format!(
                    "{} to {} {:.3} ns",
                    name_of(e.launch),
                    name_of(e.capture),
                    e.setup?
                ))
            })
            .collect();
        if !given.is_empty() {
            eprintln!(
                "note: clocks of one clock manager, timed across against what a constraint \
                 gives: {}",
                given.join(", ")
            );
        }
        // The placement's estimate by the curve the routes follow, with the
        // fitted model: see `xray::PLACE_WIRE_CURVE`.
        if delay_model == reticle::fpga::xray::DelayModel::Vivado {
            options.wire_curve = Some(reticle::fpga::xray::place_wire_curve(timing.wire));
        }
        if timing_driven {
            options.timing = Some(timing);
        } else {
            analysis = Some(timing);
        }
        names
    } else {
        Vec::new()
    };
    laps.lap("time the netlist");
    // Each node's delay, for the routing and its estimate below; only a
    // build that is timed, driven or not, reads the tile types' timing files.
    let node_delay = if options.timing.is_some() || analysis.is_some() {
        Some(
            db.node_delays(&files, &fabric.arch, &graph, delay_model, grade)
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    laps.lap("read the node delays");
    // With the fitted model, a route's latest paths' cells are given other bels
    // of their tiles and the placement routed again from that route, the
    // second route kept if it is faster: see `place::refine_bels`.
    if delay_model == reticle::fpga::xray::DelayModel::Vivado
        && options.timing.is_some()
        && let Some(delays) = node_delay.as_ref()
    {
        options.bel_delays = Some(reticle::fpga::place::BelDelays {
            node_delay: std::sync::Arc::from(delays.as_slice()),
            movable: reticle::fpga::xray::lut_movable_inputs(design, top, &netlist),
        });
    }
    // A route that fails says why. Writing the file anyway is the right
    // thing — a partly configured bitstream is still worth looking at —
    // but the reason goes in the report rather than into a shrug.
    //
    // A clock is steered onto the global network rather than merely
    // allowed it: see `XrayFabric::clock_node_costs` for what happened
    // without this, which was a hold violation on the part. And only a
    // clock may enter it: this network has entries from general routing,
    // so a cheap one would draw data onto it too.
    // A clock manager's clock outputs are clocks as much as a buffer's are,
    // and reaching a `BUFG` from a CMT the clock row away takes the
    // network's own wires; its `LOCKED` and DRP outputs are data, and stay
    // off it.
    let network_signals: Vec<bool> = netlist
        .signals
        .iter()
        .map(|signal| {
            signal.driver.is_some_and(|pin| {
                let pin = &netlist.pins[pin];
                match netlist.instances[pin.instance].kind.as_str() {
                    "gb" | "bufh" | "bufr" | "bufio" => true,
                    "pll" | "mmcm" => pin.role.starts_with("out") || pin.role.starts_with("fbout"),
                    _ => false,
                }
            }) || signal.sinks.iter().any(|sink| {
                // A `BUFH` reads the clock row's multiplexer, which is on the
                // network, whatever is on its input.
                let pin = &netlist.pins[*sink];
                pin.role == "i" && netlist.instances[pin.instance].kind == "bufh"
            })
        })
        .collect();
    // The clock pins `XrayFabric::clock_network_use` judges, of a clock a
    // global buffer drives: each is reached over the network alone. See
    // `RouteOptions::network_pins`.
    let network_pins: Vec<bool> = netlist
        .pins
        .iter()
        .map(|pin| {
            let clock_pin =
                reticle::fpga::xray::clock_pin_roles(&netlist.instances[pin.instance].kind)
                    .contains(&pin.role.as_str());
            clock_pin
                && pin
                    .signal
                    .and_then(|s| netlist.signals[s].driver)
                    .is_some_and(|d| {
                        matches!(
                            netlist.instances[netlist.pins[d].instance].kind.as_str(),
                            "gb" | "bufh" | "bufr" | "bufio"
                        )
                    })
        })
        .collect();
    // `--route-attempts`: a route that does not converge is placed again
    // with the next seed and routed again, so that a placement the router
    // cannot finish costs a build its time and not its bitstream. On the
    // ChipWhisperer-Husky Plus about one placement in six held a few
    // nodes twice after 100 passes, each time a dense tile whose bypass
    // inputs two signals needed (`docs/fpga-xray.md`); the next seed of the
    // same sources routed.
    let mut attempts_left = route_attempts(args)?.saturating_sub(1);
    let mut failure = None;
    // What the timing was before a placement said where each cell is, for the
    // next attempt to start from.
    let unplaced_timing = options.timing.clone();
    // A placement whose cells the pass after its route gave other bels, to be
    // routed again (`place::refine_bels`), and its first route, kept if the
    // second is no faster.
    struct FirstRoute {
        placement: reticle::fpga::place::Placement,
        report: reticle::fpga::place::PlacementReport,
        routed: Result<
            (reticle::fpga::Routing, reticle::fpga::route::RoutingReport),
            reticle::fpga::route::RouteError,
        >,
        timing: Option<reticle::fpga::place::PlaceTiming>,
        longest: Vec<u64>,
    }
    let mut refined: Option<(
        reticle::fpga::place::Placement,
        reticle::fpga::place::PlacementReport,
    )> = None;
    let mut first_route: Option<FirstRoute> = None;
    // The router's lookahead, built by the first route and read by the second:
    // see `RouteOptions::lookahead_shared`.
    let lookahead = std::sync::Arc::new(std::sync::OnceLock::new());
    // The constants' wires are said once, for the first placement routed.
    let mut tie_plan_said = false;
    let (placement, placement_report, routed_at) = loop {
        options.timing.clone_from(&unplaced_timing);
        let fresh = refined.is_none();
        let mut rules = None;
        let (mut placement, placement_report) = match refined.take() {
            Some(moved) => moved,
            None => {
                let (placement, report, kept) =
                    place_keeping_rules(&netlist, &fabric.arch, &graph, constraints, &options)
                        .map_err(|e| no_sites(&e))?;
                rules = kept;
                (placement, report)
            }
        };
        // Only the ways through a lookup table this placement needs are open:
        // a flip-flop takes its bypass input first, as Vivado's do. See
        // `place::route_throughs_needed`.
        let needed = placement_report.route_throughs_needed.clone();
        // The cells' own figures where the placement says them, for the
        // route and its estimate: see `xray::place_timing_on_sites`, by which a
        // flip-flop at the end of a way has a setup of its own.
        if let Some(timing) = options.timing.as_mut() {
            // The connections the placement made on dedicated wiring, which
            // the router's first pass estimates as the placement did
            // (`PlaceTiming::local`).
            timing.local.clone_from(&placement_report.local);
            // And when the clock reaches each register (`PlaceTiming::skew`).
            timing.skew_from(&placement);
            reticle::fpga::xray::place_timing_on_sites(
                timing,
                delay_model,
                grade,
                &netlist,
                &graph,
                &placement,
                &needed,
            );
        }
        // Each delay's controller in the clock row of its region; a placement
        // given other bels has them already.
        if fresh {
            fabric.place_io_delay_controllers(&delays, &netlist, &graph, &mut placement)?;
        }
        laps.lap("place");
        // What the placement did, said once: a placement given other bels
        // after its route is that placement still.
        if fresh {
            if !placement_report.outside_budget.is_empty() {
                eprintln!(
                    "warning: {} register(s) held near their pads for an input's budget found no site \
                     there and were seated farther, so those inputs may be late: {}",
                    placement_report.outside_budget.len(),
                    placement_report.outside_budget.join(", ")
                );
            }
            for (round, estimate) in placement_report.timing.iter().enumerate() {
                let paths: Vec<String> = domains
                    .iter()
                    .zip(&estimate.longest_ps)
                    .zip(options.timing.iter().flat_map(|t| t.periods.iter()))
                    .map(|((name, ps), period)| {
                        format!("{name} {:.2} ns of {period} ns", *ps as f64 / 1000.0)
                    })
                    .collect();
                eprintln!(
                    "note: placement timing estimate, round {round}: {}; {} signal(s) over half critical, wirelength {}",
                    if paths.is_empty() {
                        "no clock is constrained".to_owned()
                    } else {
                        paths.join(", ")
                    },
                    estimate.critical,
                    estimate.hpwl
                );
            }
            if let Some(round) = placement_report.kept_round {
                eprintln!(
                    "note: the placement of round {round}'s estimate is kept, the last's being \
                     later (`--place-rounds {}`)",
                    args.option("place-rounds").unwrap_or("best")
                );
            }
            if let Some((most, over)) = placement_report.clock_regions {
                eprintln!(
                    "note: clock regions: at most {most} clock(s) asked of one, {over} region(s) past their {} lines",
                    options.clock_region_lines
                );
                if placement_report.clock_moves > 0 {
                    eprintln!(
                        "note: {} cell(s) moved after the anneal to take a clock out of a full clock region",
                        placement_report.clock_moves
                    );
                }
                for (clock, readers) in &placement_report.busiest_region {
                    eprintln!("  the busiest's {clock}: {readers} cell(s)");
                }
            }
            // As the ECP5 flow does: what legalisation moved and the wirelength
            // the anneal reached, which is what a route's congestion is read
            // against, and the schedule when it is asked for.
            if args.flag("report") {
                eprint!("{}", placement_report.to_text());
            }
            if args.flag("place-schedule") {
                eprint!("{}", placement_report.schedule_text());
            }
        }

        // The ground fans the block RAMs' zero ties will need are closed to
        // every signal, the clocks included: a tie made after routing found
        // them spent as hops. See `XrayFabric::block_ram_ground_fans`. The
        // Vivado model's tied wires are shut outright, and not by a base cost
        // that would weigh in what a delay costs: see `RouteOptions::closed`.
        let mut node_base = fabric.node_costs(&graph, reticle::fpga::xray::CLOCK_PREFERENCE);
        let mut network = fabric.clock_network_nodes(&graph);
        let ties = fabric
            .block_ram_ground_fans(design, top, &graph, &netlist, &placement)
            .map_err(|e| e.to_string())?;
        let fitted = delay_model == reticle::fpga::xray::DelayModel::Vivado;
        let mut closed = Vec::new();
        // Every constant pin's wires, decided now and the router's to keep
        // off from its first pass: a tie chosen after the route had what the
        // route left it, which was sometimes nothing. A placement whose
        // constants cannot all be given wires stops here, before it is
        // routed. See `xray::TiePlan`.
        let tie_plan = fabric
            .plan_ties(design, top, &graph, &netlist, &placement)
            .map_err(|e| format!("before routing, giving each constant pin its wires: {e}"))?;
        tie_plan.close(graph.nodes.len(), &mut closed);
        if !tie_plan_said && tie_plan.nodes().next().is_some() {
            tie_plan_said = true;
            eprintln!(
                "note: before routing, {} wire(s) kept for the design's constant pins: {} held \
                 at zero over {} pip(s), {} left undriven for a one",
                tie_plan.zero.len() + tie_plan.one.len(),
                tie_plan.zero.len(),
                tie_plan.pips.len(),
                tie_plan.one.len()
            );
        }
        ties.close(graph.nodes.len(), &mut node_base, &mut network, &mut closed);
        // And the wires Vivado's ground to a carry lane nothing reads will
        // hold, under the fitted model, whose builds are given to Vivado to
        // time: see `XrayFabric::unread_lane_ties`.
        if fitted {
            fabric.unread_lane_ties(&graph, &netlist, &placement).close(
                graph.nodes.len(),
                &mut node_base,
                &mut network,
                &mut closed,
            );
        }
        // And the wires a carry generate's or a flip-flop's constant data's tie
        // on its bypass input will hold: see `XrayFabric::bypass_tie_wires`.
        // Nothing without one.
        fabric.bypass_tie_wires(&graph, &netlist, &placement).close(
            graph.nodes.len(),
            &mut node_base,
            &mut network,
            &mut closed,
        );
        // And a clock manager's buffered reference comes in on the clock row,
        // not off the interconnect: see `XrayFabric::buffered_reference_entries`.
        fabric
            .buffered_reference_entries(&graph, &netlist, &placement)
            .close(graph.nodes.len(), &mut node_base, &mut network, &mut closed);
        // A lookup table's inputs are the router's to choose among, and the
        // truth table follows them below. See `xray::lutswap`.
        let mut equivalent =
            reticle::fpga::xray::lut_input_classes(design, top, &netlist, &graph, &placement);
        // The ways `needed` names, and no others.
        fabric.route_through_nodes(&graph, &needed, &mut closed, &mut equivalent);
        let route_options = RouteOptions {
            node_base,
            network,
            closed,
            network_signals: network_signals.clone(),
            // And a clock comes off the network at the pin, not a hop before:
            // see `RouteOptions::network_entry`.
            network_entry: fabric.clock_pin_entries(&graph),
            network_pins: network_pins.clone(),
            // A pad's clock reaches its global buffers before anything else
            // it drives: see `RouteOptions::first`. Not its clock managers:
            // the pad's road reaches only those of its own clock region, and
            // on the Husky Plus the bus clock's other was a PLL across the
            // die, which, routed first, laid a trunk of general routing past
            // the buffer column that all four buffers then joined.
            first: netlist
                .pins
                .iter()
                .map(|pin| {
                    let from_a_pad = pin
                        .signal
                        .and_then(|signal| netlist.signals[signal].driver)
                        .is_some_and(|driver| {
                            netlist.instances[netlist.pins[driver].instance].kind == "io"
                        });
                    from_a_pad
                        && matches!(
                            netlist.instances[pin.instance].kind.as_str(),
                            "gb" | "bufh" | "bufr" | "bufio"
                        )
                        && (pin.role == "i" || pin.role == "i1")
                })
                .collect(),
            // Try the pins first only once a forward search has grown
            // large. Short local connections keep their usual paths.
            reverse_after: 32_768,
            on_iteration: laps.on.then_some(print_iteration as fn(&_)),
            // See `xray::ASTAR_WEIGHT`. After the first pass only the signals
            // that share a node are rerouted, as the UltraScale+ flow does: a
            // pass over every net of a design the size of the
            // ChipWhisperer-Husky is minutes, and most of them were never in
            // contention. The first pass charges nothing for congestion and
            // the later ones keep a data signal in its box, both as VPR does;
            // `RouteOptions` has why each. The congestion charge grows by
            // VPR's 1.3 a pass, not the default 1.8: on the
            // ChipWhisperer-Husky the two reached the same overuse, 83,000
            // nodes, at the twelfth pass and 2,049 s and at the ninth and
            // 3,216 s — a charge that grows fast makes every wire through a
            // congested tile dear before the estimate knows it, and the
            // searches flood.
            astar_weight: reticle::fpga::xray::ASTAR_WEIGHT,
            lookahead: reticle::fpga::xray::LOOKAHEAD_WEIGHT,
            lookahead_shared: Some(std::sync::Arc::clone(&lookahead)),
            reroute_congested_only: true,
            // And a congested signal keeps its clear branches: see
            // `RouteOptions::incremental`.
            incremental: true,
            first_pass_present: Some(0.0),
            bounding_margin: Some(3),
            present_growth: reticle::fpga::xray::PRESENT_GROWTH,
            // An uncritical search crosses a held wire sooner while the
            // route is far from legal: see `xray::UNCRITICAL_PRESENT_CAP`.
            uncritical_present_cap: reticle::fpga::xray::UNCRITICAL_PRESENT_CAP,
            uncritical_cap_until: reticle::fpga::xray::UNCRITICAL_CAP_UNTIL,
            max_iterations: route_passes(args)?,
            // A placement given other bels after its first route is routed
            // again from that route: see `RouteOptions::start`.
            start: first_route
                .as_ref()
                .and_then(|first| first.routed.as_ref().ok())
                .map(|(routing, _)| routing.clone()),
            equivalent,
            // `--timing-driven` routes for time as well: each pass is analysed
            // as the placement was, per clock domain, from each connection's
            // routed delay, and a critical connection weighs delay over
            // congestion. See `route::Timing::paths`.
            timing: node_delay.as_ref().and_then(|delays| {
                options
                    .timing
                    .clone()
                    .map(|paths| reticle::fpga::route::Timing {
                        node_delay: delays.clone(),
                        cell_delay: 0,
                        combinational: Vec::new(),
                        clock_roles: Vec::new(),
                        max_criticality: 0.99,
                        cleanups: 2,
                        // The grade's share of a tile under the fitted model:
                        // see `xray::route_tile_delay_ps`.
                        tile_delay: if fitted {
                            reticle::fpga::xray::route_tile_delay_ps(grade)
                        } else {
                            reticle::fpga::xray::ROUTE_TILE_DELAY_PS
                        },
                        // Under the fitted model the exponent is lower and
                        // its thresholds move with it, a picosecond is
                        // weighed against the fabric's own wires and not its
                        // ties, and a criticality once given is kept: see
                        // `xray::FITTED_CRITICALITY_EXPONENT`. The legacy
                        // model, which the Husky builds with, routes as it did.
                        exponent: if fitted {
                            reticle::fpga::xray::FITTED_CRITICALITY_EXPONENT
                        } else {
                            reticle::fpga::xray::CRITICALITY_EXPONENT
                        },
                        passes: 4,
                        reroute_above: if fitted {
                            reticle::fpga::xray::FITTED_REROUTE_ABOVE
                        } else {
                            0.9
                        },
                        paths: Some(paths),
                        present_cap: reticle::fpga::xray::CRITICAL_PRESENT_CAP,
                        present_cap_run: reticle::fpga::xray::CRITICAL_CAP_RUN,
                        search_budget: reticle::fpga::route::CRITICAL_SEARCH_BUDGET,
                        // Under the fitted model each pass is timed as its
                        // report is, a branch's load included; a critical
                        // connection may take a held fast input of its table;
                        // a critical search's estimate is not inflated past
                        // what the rest of its way costs; and the first pass
                        // starts from the placement's estimate. See
                        // `route::Timing` and `docs/fpga-vivado-parity.md`.
                        branch: if fitted {
                            reticle::fpga::xray::delay::branch_load(grade)
                        } else {
                            reticle::fpga::route::BranchLoad::NONE
                        },
                        claim_inputs: if fitted {
                            reticle::fpga::xray::FITTED_CLAIM_INPUTS
                        } else {
                            f64::INFINITY
                        },
                        critical_astar: if fitted {
                            reticle::fpga::xray::CRITICAL_ASTAR_WEIGHT
                        } else {
                            0.0
                        },
                        seed_from_placement: fitted,
                        delay_weight: if fitted {
                            reticle::fpga::xray::FITTED_DELAY_WEIGHT
                        } else {
                            0.0
                        },
                        keep_criticality: fitted,
                        // And a legal route's late lookup tables given their
                        // pins again: see `xray::FITTED_REFINE_ROUNDS`.
                        refine_rounds: if fitted {
                            reticle::fpga::xray::FITTED_REFINE_ROUNDS
                        } else {
                            0
                        },
                        refine_above: reticle::fpga::xray::FITTED_REFINE_ABOVE,
                        // Its searches read the router's lookahead: see
                        // `xray::FITTED_REFINE_LOOKAHEAD`.
                        refine_lookahead: if fitted {
                            reticle::fpga::xray::FITTED_REFINE_LOOKAHEAD
                        } else {
                            0.0
                        },
                        // And every connection weighed against its group's
                        // latest path, whether the period is met or not: see
                        // `place::path_slack_against`.
                        against_longest: fitted,
                    })
            }),
            ..RouteOptions::default()
        };
        let routed_at = route(&netlist, &graph, &placement, &route_options);
        laps.lap("route");
        // The routed estimate's latest path of each domain, for the pass
        // after the route and for choosing between its two routes.
        let routed_longest = |routing: &reticle::fpga::Routing,
                              placement: &reticle::fpga::place::Placement,
                              timing: Option<&reticle::fpga::place::PlaceTiming>|
         -> Option<(Vec<f64>, Vec<u64>)> {
            let (delays, paths) = (node_delay.as_ref()?, timing?);
            let wire = reticle::fpga::route::connection_delays(
                &netlist,
                &graph,
                placement,
                routing,
                delays,
                reticle::fpga::xray::delay::branch_load(grade),
            );
            let (_, longest) = reticle::fpga::place::path_criticality(&netlist, paths, &wire);
            Some((wire, longest))
        };
        if let Some(first) = first_route.take() {
            // The second route, of the placement given other bels: kept only
            // if it is whole, its clocks on the network, and its timing
            // better with each domain measured against its own period.
            let longest = match &routed_at {
                Ok((routing, _))
                    if fabric
                        .clock_network_use(&netlist, &placement, &graph, routing)
                        .off_network
                        .is_empty() =>
                {
                    routed_longest(routing, &placement, options.timing.as_ref()).map(|(_, l)| l)
                }
                _ => None,
            };
            let faster = longest.is_some_and(|longest| {
                first.timing.as_ref().is_some_and(|timing| {
                    reticle::fpga::place::prefer_timing(&timing.periods, &longest, &first.longest)
                })
            });
            if !faster {
                eprintln!(
                    "note: the route of the cells given other bels was no faster, and the first is kept"
                );
                options.timing = first.timing;
                break (first.placement, first.report, first.routed);
            }
            eprintln!("note: the route of the cells given other bels was faster, and is kept");
            break (placement, placement_report, routed_at);
        }
        if let Err(error @ reticle::fpga::route::RouteError::Congested { .. }) = &routed_at
            && attempts_left > 0
        {
            attempts_left -= 1;
            options.seed = options.seed.wrapping_add(1);
            seeded(&mut options);
            eprintln!(
                "note: {error}\nnote: placing again with seed {} and routing again \
                 (`--route-attempts`)",
                options.seed
            );
            continue;
        }
        // And one whose clocks came off the network somewhere, which is
        // refused below: the next placement is as likely to keep them on
        // it as this one was. On the Husky Plus one seed in a few dozen
        // took ten clock pins of `reg_clockglitch` over general routing.
        let off_network = match &routed_at {
            Ok((routing, _)) => fabric
                .clock_network_use(&netlist, &placement, &graph, routing)
                .off_network
                .len(),
            Err(_) => 0,
        };
        if off_network > 0 && attempts_left > 0 {
            attempts_left -= 1;
            options.seed = options.seed.wrapping_add(1);
            seeded(&mut options);
            eprintln!(
                "note: {off_network} clock pin(s) a global buffer drives were reached through \
                 general interconnect\nnote: placing again with seed {} and routing again \
                 (`--route-attempts`)",
                options.seed
            );
            continue;
        }
        if let (Some(rules), Ok((routing, _)), Some(timing)) =
            (rules.as_ref(), &routed_at, options.timing.as_ref())
            && let Some((wire, longest)) = routed_longest(routing, &placement, Some(timing))
        {
            // A route that misses its period by half is not one that other
            // bels and a second route will bring in, and the second route of a
            // large design costs as much as the first: see
            // `xray::SECOND_ROUTE_WITHIN`. A domain with no period is not
            // counted, so a design with no constraint is built as it was.
            //
            // By each domain's own paths, and not by the paths into it from
            // a related clock (`PlaceTiming::related`), which `longest`
            // counts scaled into the capturing clock's period: a crossing
            // 2.57 ns late of the 2 ns between two outputs' edges read as
            // 2.28 periods of a 16 ns clock whose own paths met it, and a
            // design with three such crossings had none of its domains
            // refined. The ratio was measured on paths inside a domain, where
            // half a period over is nanoseconds the pass cannot buy; a
            // crossing with one or two nanoseconds between its edges is half
            // over by less than one, and says nothing of whether the domains'
            // own paths are near enough to gain.
            let own = if timing.related.is_empty() {
                None
            } else {
                let mut inside = timing.clone();
                inside.related.clear();
                Some(reticle::fpga::place::path_criticality(&netlist, &inside, &wire).1)
            };
            let over = timing
                .periods
                .iter()
                .zip(own.as_ref().unwrap_or(&longest))
                .filter(|(period, longest)| **period > 0.0 && **longest > 0)
                .map(|(period, longest)| *longest as f64 / 1000.0 / *period)
                .fold(0.0f64, f64::max);
            if over > reticle::fpga::xray::SECOND_ROUTE_WITHIN {
                eprintln!(
                    "note: the route's longest path is {over:.2} of its period, past {:.2}: its \
                     cells are not given other bels and it is not routed again",
                    reticle::fpga::xray::SECOND_ROUTE_WITHIN
                );
                break (placement, placement_report, routed_at);
            }
            let mut moved = placement.clone();
            let refined_bels =
                refine_bels(&netlist, &graph, rules, &options, timing, &wire, &mut moved);
            laps.lap("give cells other bels");
            // A pass that broke a rule is a fault in it, and costs the build
            // nothing: the route it would have bettered stands.
            let (bels, needed) = match refined_bels {
                Ok(done) => done,
                Err(error) => {
                    eprintln!(
                        "warning: the cells of late paths were not given other bels ({error}); \
                         the route stands"
                    );
                    break (placement, placement_report, routed_at);
                }
            };
            let said = |ps: &[u64]| {
                ps.iter()
                    .map(|p| format!("{:.3}", *p as f64 / 1000.0))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            eprintln!(
                // Not "latest path": what a log's reader looks for to find the
                // path the route's report lists (`tests/fpga_xray_muxf.rs`).
                "note: {} cell(s) on late paths given other bels of their tiles{}: the longest \
                 {} ns before, {} ns after, with the route's own delays between tiles",
                bels.moves,
                if bels.undone {
                    " and put back, no earlier"
                } else {
                    ""
                },
                said(&bels.before_ps),
                said(&bels.after_ps)
            );
            if bels.moves > 0 {
                let mut report = placement_report.clone();
                report.route_throughs_needed = needed;
                refined = Some((moved, report));
                first_route = Some(FirstRoute {
                    placement,
                    report: placement_report,
                    routed: routed_at,
                    timing: options.timing.clone(),
                    longest,
                });
                continue;
            }
        }
        break (placement, placement_report, routed_at);
    };
    let (routing, routed) = match routed_at {
        Ok((routing, report)) => {
            if report.gave_up > 0 {
                eprintln!(
                    "note: {} critical search(es) gave up at their budget and were routed for congestion alone",
                    report.gave_up
                );
            }
            if report.refined > 0 {
                eprintln!(
                    "note: the refinement gave {} late lookup table(s) and sink(s) new routes",
                    report.refined
                );
            }
            if let Some(pass) = report.kept_legal {
                eprintln!(
                    "note: a clean-up of the critical signals did not converge, so the legal routing of pass {pass} was kept"
                );
            }
            (routing, report.signals)
        }
        Err(e) => {
            failure = Some(e.to_string());
            (reticle::fpga::Routing::new(netlist.signals.len()), 0)
        }
    };
    // A build that was not timing-driven has its timing put on the sites
    // its placement chose only now, as a timing-driven one has each round's.
    if let Some(timing) = analysis.as_mut() {
        timing.local.clone_from(&placement_report.local);
        timing.skew_from(&placement);
        reticle::fpga::xray::place_timing_on_sites(
            timing,
            delay_model,
            grade,
            &netlist,
            &graph,
            &placement,
            &placement_report.route_throughs_needed,
        );
    }
    // What the route made of each domain's paths, by the same model the
    // placement estimate used: the routed counterpart of the line above.
    // Timing-driven or not: see `analysis`.
    if let (Some(delays), Some(paths), None) = (
        &node_delay,
        options.timing.as_ref().or(analysis.as_ref()),
        &failure,
    ) {
        // And the branches' load on a connection's way, which the fitted
        // model charges and a sum of wires does not: see `xray::delay`.
        let branch = match delay_model {
            reticle::fpga::xray::DelayModel::Vivado => {
                reticle::fpga::xray::delay::branch_load(grade)
            }
            reticle::fpga::xray::DelayModel::Legacy => reticle::fpga::route::BranchLoad::NONE,
        };
        let wire = reticle::fpga::route::connection_delays(
            &netlist, &graph, &placement, &routing, delays, branch,
        );
        let (_, longest) = reticle::fpga::place::path_criticality(&netlist, paths, &wire);
        let domains_text: Vec<String> = domains
            .iter()
            .zip(&longest)
            .zip(&paths.periods)
            .map(|((name, ps), period)| {
                #[allow(clippy::cast_precision_loss, reason = "picoseconds to nanoseconds")]
                let ns = *ps as f64 / 1000.0;
                format!("{name} {ns:.2} ns of {period} ns")
            })
            .collect();
        eprintln!("note: routed timing estimate: {}", domains_text.join(", "));
        // And each clock that misses its period, warned of: see
        // `fpga::period`. Its latest endpoint is the one furthest past what
        // it is required by, among the domain's own.
        let arrivals = reticle::fpga::place::endpoint_arrivals(&netlist, paths, &wire);
        let estimates: Vec<reticle::fpga::period::ClockEstimate> = domains
            .iter()
            .zip(&longest)
            .zip(&paths.periods)
            .enumerate()
            .map(|(d, ((name, ps), period))| {
                let mine = arrivals.iter().filter(|a| a.1 == d);
                let late = mine.clone().filter(|a| a.2 > a.3 + 0.0005).count();
                let worst = mine.max_by(|a, b| (a.2 - a.3).total_cmp(&(b.2 - b.3))).map(
                    |&(pin, _, at, required)| {
                        let pin = &netlist.pins[pin];
                        // A path not allowed the period — from the clock's
                        // other edge, from a related clock, or by a
                        // constraint — is in the estimate in periods of
                        // this clock, and here as it is.
                        let allowed = if let Some(delay) = paths.output_delay_of(pin.instance) {
                            format!(
                                " (a pad held by an output delay of {delay:.2} ns, which the \
                                 estimate counts with the clock's way in and the output \
                                 buffer: `routed output delays` above takes it apart)"
                            )
                        } else if (required - period).abs() > 0.0005 {
                            format!(
                                " (a path allowed {required:.2} ns, which the estimate counts \
                                 in this clock's periods)"
                            )
                        } else {
                            String::new()
                        };
                        (
                            format!(
                                "`{}`.{}{allowed}",
                                netlist.instances[pin.instance].name, pin.role
                            ),
                            at,
                        )
                    },
                );
                #[allow(clippy::cast_precision_loss, reason = "picoseconds to nanoseconds")]
                let estimate_ns = *ps as f64 / 1000.0;
                reticle::fpga::period::ClockEstimate {
                    clock: name.clone(),
                    period_ns: *period,
                    estimate_ns,
                    late_endpoints: Some(late),
                    worst_endpoint: worst,
                    span: constraints
                        .clocks
                        .iter()
                        .find(|c| c.name == reticle::fpga::xray::clock_of_domain(name))
                        .map(|c| c.span),
                }
            })
            .collect();
        period.append(&mut reticle::fpga::period::period_check(
            &estimates,
            if timing_driven {
                reticle::fpga::period::Driven::Yes
            } else {
                reticle::fpga::period::Driven::No
            },
            match delay_model {
                reticle::fpga::xray::DelayModel::Vivado => {
                    "the delay model fitted to Vivado's timer"
                }
                reticle::fpga::xray::DelayModel::Legacy => "the legacy delay model",
            },
        ));
        // The pads an output delay holds, each with the latest path to it,
        // said as the constraint is written: the arrival at the pad after
        // the clock's edge at its own pad, against the capturing edge less
        // the delay. They are endpoints of their clocks already, counted in
        // the lines above with the delay in their capture; a late one is one
        // of the clock's late endpoints, and this is where it is taken apart.
        let held =
            reticle::fpga::xray::output_delay_checks(&netlist, paths, &wire, delay_model, grade);
        if !held.is_empty() {
            let late = held.iter().filter(|c| c.slack_ns() < -0.0005).count();
            eprintln!(
                "note: routed output delays: {} path group(s) to {} pad(s), {late} late; each \
                 arrival is the clock from its pad to a register, the register's clock to the \
                 pad's buffer, and the buffer:",
                held.len(),
                {
                    let mut pads: Vec<&str> = held.iter().map(|c| c.pad.as_str()).collect();
                    pads.sort_unstable();
                    pads.dedup();
                    pads.len()
                }
            );
            let mut by_slack: Vec<&reticle::fpga::xray::OutputDelayCheck> = held.iter().collect();
            by_slack.sort_by(|a, b| {
                a.slack_ns()
                    .total_cmp(&b.slack_ns())
                    .then_with(|| a.pad.cmp(&b.pad))
                    .then_with(|| a.role.cmp(&b.role))
            });
            // Every late one, and the least slack of the rest: a bus has a
            // line for each pad in the endpoints file.
            let shown = late.max(1).min(by_slack.len());
            for check in &by_slack[..shown] {
                let from = if check.launch == check.capture {
                    String::new()
                } else {
                    format!(
                        " from {}",
                        domains.get(check.launch).map_or("?", String::as_str)
                    )
                };
                eprintln!(
                    "    {}.{} ({}{from}): {:.3} ns = {:.3} + {:.3} + {:.3}, required by \
                     {:.3} ns (the edge less the delay of {:.3} ns), slack {:.3} ns{}",
                    check.pad,
                    check.role,
                    domains.get(check.capture).map_or("?", String::as_str),
                    check.arrival_ns(),
                    check.clock_ns,
                    check.data_ns,
                    check.buffer_ns,
                    check.required_ns,
                    check.delay_ns,
                    check.slack_ns(),
                    if check.slack_ns() < -0.0005 {
                        ", LATE"
                    } else {
                        ""
                    }
                );
            }
            if shown < by_slack.len() {
                eprintln!(
                    "    and {} more with more slack (`--timing-endpoints` lists every one)",
                    by_slack.len() - shown
                );
            }
        }
        // The paths between two clocks: timed, and counted in the line above,
        // between two outputs of one clock manager; reported and not timed
        // between any other two. See `place::clock_crossings`.
        let name_of = |d: usize| domains.get(d).map_or("?", String::as_str);
        let crossings = reticle::fpga::place::clock_crossings(&netlist, paths, &wire);
        for (edges, what) in [
            (
                false,
                "routed paths between clocks of one clock manager, timed",
            ),
            (
                true,
                "routed paths between the two edges of one clock, timed",
            ),
        ] {
            let timed: Vec<String> = crossings
                .iter()
                .filter(|c| paths.edges_of_one_clock(c.launch, c.capture) == edges)
                .filter_map(|c| {
                    let (setup, slack) = (c.setup?, c.slack?);
                    // The least slack is the relation less the latest
                    // arrival unless an endpoint is allowed another time: a
                    // maximum delay's, or a multicycle path's periods.
                    let other = if (setup - c.latest - slack).abs() > 0.0005 {
                        ", a constraint giving some of them another time"
                    } else {
                        ""
                    };
                    Some(format!(
                        "{} to {} {} endpoint(s), latest {:.2} ns of {setup:.2} ns between \
                         edges, slack {slack:.2} ns{other}",
                        name_of(c.launch),
                        name_of(c.capture),
                        c.endpoints,
                        c.latest
                    ))
                })
                .collect();
            if !timed.is_empty() {
                eprintln!("note: {what}: {}", timed.join("; "));
            }
        }
        // A pair a constraint leaves untimed is said apart from the pairs
        // not known to be related: it is the user's own statement, and the
        // line is where to see that it took.
        let by_constraint = |c: &reticle::fpga::place::ClockCrossing| {
            paths
                .excepted
                .iter()
                .any(|e| e.setup.is_none() && e.launch == c.launch && e.capture == c.capture)
        };
        for (excepted, what) in [
            (
                true,
                "routed paths between clocks of one clock manager, not timed by a constraint",
            ),
            (
                false,
                "routed paths between clocks not known to be related, not timed",
            ),
        ] {
            let untimed: Vec<String> = crossings
                .iter()
                .filter(|c| c.setup.is_none() && by_constraint(c) == excepted)
                .map(|c| {
                    format!(
                        "{} to {} {} endpoint(s), latest {:.2} ns",
                        name_of(c.launch),
                        name_of(c.capture),
                        c.endpoints,
                        c.latest
                    )
                })
                .collect();
            if !untimed.is_empty() {
                eprintln!("note: {what}: {}", untimed.join("; "));
            }
        }
        // What a connection costs against how far it goes, for the
        // placement's estimate (`xray::timing::WIRE`) to be checked
        // against: the mean routed delay of the connections in each band
        // of tile distance.
        let mut bands = [(0usize, 0.0f64); 8];
        let edges = [0u32, 2, 5, 10, 20, 40, 80, 160];
        for signal in &netlist.signals {
            let Some(driver) = signal.driver else {
                continue;
            };
            let Some(a) = placement
                .site_of(netlist.pins[driver].instance)
                .map(|s| graph.sites[s].tile)
            else {
                continue;
            };
            for sink in &signal.sinks {
                let Some(b) = placement
                    .site_of(netlist.pins[*sink].instance)
                    .map(|s| graph.sites[s].tile)
                else {
                    continue;
                };
                if wire[*sink] <= 0.0 {
                    continue;
                }
                let tiles = a.0.abs_diff(b.0) + a.1.abs_diff(b.1);
                let band = edges.iter().rposition(|e| tiles >= *e).unwrap_or(0);
                bands[band].0 += 1;
                bands[band].1 += wire[*sink];
            }
        }
        let text: Vec<String> = bands
            .iter()
            .zip(edges)
            .filter(|((n, _), _)| *n > 0)
            .map(|((n, sum), edge)| {
                #[allow(clippy::cast_precision_loss, reason = "a mean")]
                let mean = sum / *n as f64;
                format!("{edge}+ tiles {mean:.2} ns ({n})")
            })
            .collect();
        eprintln!(
            "note: routed connections, mean delay by distance: {}",
            text.join(", ")
        );
        // And as `WIRE`'s three numbers: a least-squares line through the
        // narrow signals' connections, and the extra a tile the wide
        // ones' take over it.
        let mut narrow = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut wide = (0.0f64, 0.0f64, 0.0f64);
        for signal in &netlist.signals {
            let Some(driver) = signal.driver else {
                continue;
            };
            let Some(a) = placement
                .site_of(netlist.pins[driver].instance)
                .map(|s| graph.sites[s].tile)
            else {
                continue;
            };
            for sink in &signal.sinks {
                let Some(b) = placement
                    .site_of(netlist.pins[*sink].instance)
                    .map(|s| graph.sites[s].tile)
                else {
                    continue;
                };
                if wire[*sink] <= 0.0 {
                    continue;
                }
                let t = f64::from(a.0.abs_diff(b.0) + a.1.abs_diff(b.1));
                let d = wire[*sink];
                if signal.sinks.len() > reticle::fpga::place::WIDE_FANOUT {
                    wide.0 += 1.0;
                    wide.1 += t;
                    wide.2 += d;
                } else {
                    narrow.0 += 1.0;
                    narrow.1 += t;
                    narrow.2 += d;
                    narrow.3 += t * t;
                    narrow.4 += t * d;
                }
            }
        }
        let (n, st, sd, stt, std) = narrow;
        if n > 1.0 && n * stt - st * st > 0.0 {
            let slope = (n * std - st * sd) / (n * stt - st * st);
            let intercept = (sd - slope * st) / n;
            // The wide signals' extra a tile: what their delay is over the
            // narrow line, per tile they cover.
            let extra = if wide.1 > 0.0 {
                (wide.2 - intercept * wide.0 - slope * wide.1) / wide.1
            } else {
                0.0
            };
            eprintln!(
                "note: routed connections, fitted: {intercept:.3} ns + {slope:.4} ns a tile, \
                 and {extra:.4} ns a tile more on a signal of more than {} sinks",
                reticle::fpga::place::WIDE_FANOUT
            );
        }
        // The connections the route made slowest against their distance:
        // what a detour looks like, and on which signals, against the
        // placement's own estimate of each (`place::estimated_wire`).
        let estimates = reticle::fpga::place::estimated_wire(&netlist, &graph, &placement, paths);
        let mut detours: Vec<(f64, usize, usize, u32, f64)> = Vec::new();
        for (index, signal) in netlist.signals.iter().enumerate() {
            let Some(driver) = signal.driver else {
                continue;
            };
            let Some(from) = placement
                .site_of(netlist.pins[driver].instance)
                .map(|s| graph.sites[s].tile)
            else {
                continue;
            };
            for sink in &signal.sinks {
                let Some(to) = placement
                    .site_of(netlist.pins[*sink].instance)
                    .map(|s| graph.sites[s].tile)
                else {
                    continue;
                };
                let tiles = from.0.abs_diff(to.0) + from.1.abs_diff(to.1);
                let estimate = estimates[*sink];
                if wire[*sink] > 0.0 {
                    detours.push((wire[*sink] - estimate, index, *sink, tiles, wire[*sink]));
                }
            }
        }
        detours.sort_by(|x, y| y.0.total_cmp(&x.0));
        let over = |ns: f64| detours.iter().filter(|d| d.0 > ns).count();
        eprintln!(
            "note: routed connections over the placement's estimate: {} by 1 ns, {} by 2, {} by 5, {} by 10, of {}",
            over(1.0),
            over(2.0),
            over(5.0),
            over(10.0),
            detours.len()
        );
        for (excess, signal, sink, tiles, ns) in detours.iter().take(8) {
            let pin = &netlist.pins[*sink];
            eprintln!(
                "    {:.2} ns over: {} ({} sinks) to {}.{}, {tiles} tiles, {ns:.2} ns",
                excess,
                netlist.signals[*signal].name,
                netlist.signals[*signal].sinks.len(),
                netlist.instances[pin.instance].name,
                pin.role
            );
        }
        // Where the late endpoints are, by the top-level instance their
        // cell is under: how many, and the latest.
        let mut by_module: std::collections::BTreeMap<String, (usize, f64)> =
            std::collections::BTreeMap::new();
        for (pin, domain, at, required) in
            reticle::fpga::place::endpoint_arrivals(&netlist, paths, &wire)
        {
            if at <= required {
                continue;
            }
            let cell = &netlist.instances[netlist.pins[pin].instance].name;
            let module = cell.split('.').next().unwrap_or(cell);
            let key = format!(
                "{} {module}",
                domains.get(domain).map_or("?", String::as_str)
            );
            let entry = by_module.entry(key).or_insert((0, 0.0));
            entry.0 += 1;
            entry.1 = entry.1.max(at);
        }
        let mut modules: Vec<(String, (usize, f64))> = by_module.into_iter().collect();
        modules.sort_by_key(|m| std::cmp::Reverse(m.1.0));
        eprintln!(
            "note: late endpoints by top-level instance: {}",
            modules
                .iter()
                .take(12)
                .map(|(m, (n, latest))| format!("{m} {n} (latest {latest:.1} ns)"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        // Every late endpoint's path, latest first, when asked for: the
        // summary above says where, and this says through what.
        if let Some(file) = args.option("timing-endpoints") {
            let mut text = String::new();
            for (domain, name) in domains.iter().enumerate() {
                let late =
                    reticle::fpga::place::late_paths(&netlist, paths, &wire, domain, usize::MAX);
                for (rank, (required, path)) in late.into_iter().enumerate() {
                    let Some(end) = path.last() else { continue };
                    text.push_str(&format!(
                        "{name} {:.2} ns (of {required:.2}) at {}.{}\n",
                        end.arrival,
                        netlist.instances[end.instance].name,
                        netlist.pins[end.pin].role
                    ));
                    for step in &path {
                        let pin = &netlist.pins[step.pin];
                        let tile = placement
                            .site_of(step.instance)
                            .map(|site| graph.sites[site].tile)
                            .map_or(String::new(), |(x, y)| format!(" @{x},{y}"));
                        text.push_str(&format!(
                            "    {:7.2} ns {}{}.{}{tile}\n",
                            step.arrival,
                            if pin.output { "" } else { "  <- " },
                            netlist.instances[step.instance].name,
                            pin.role
                        ));
                        // The wires of the latest paths' connections.
                        if rank < 5 && !pin.output {
                            for (ps, wire) in connection_wires(
                                &netlist, &graph, &placement, &routing, delays, step.pin,
                            ) {
                                text.push_str(&format!("               {ps:5} ps  {wire}\n"));
                            }
                        }
                    }
                }
            }
            // Every endpoint, on time or late, for what Vivado says of the same
            // ones: `tools/vivado-parity/placed_table.py`.
            for (pin, domain, at, required) in
                reticle::fpga::place::endpoint_arrivals(&netlist, paths, &wire)
            {
                let cell = &netlist.instances[netlist.pins[pin].instance].name;
                text.push_str(&format!(
                    "endpoint {} {at:.3} {required:.3} {cell}.{}\n",
                    domains.get(domain).map_or("?", String::as_str),
                    netlist.pins[pin].role
                ));
            }
            // And each pad an output delay holds, as the constraint is
            // written: `output_delay <clock> <arrival> <required> <slack>
            // <the clock's way in> <register to buffer> <buffer> <delay>
            // <pad>.<role>`.
            for check in &held {
                text.push_str(&format!(
                    "output_delay {} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {}.{}\n",
                    domains.get(check.capture).map_or("?", String::as_str),
                    check.arrival_ns(),
                    check.required_ns,
                    check.slack_ns(),
                    check.clock_ns,
                    check.data_ns,
                    check.buffer_ns,
                    check.delay_ns,
                    check.pad,
                    check.role
                ));
            }
            // And each connection's own estimate, for the same comparison a
            // wire at a time, with the wire the route reached it on: a lookup
            // table's pin is whichever of its inputs the router chose, and
            // the wire says which, where the role does not.
            for (index, signal) in netlist.signals.iter().enumerate() {
                let route = routing.route(index);
                for sink in &signal.sinks {
                    let pin = &netlist.pins[*sink];
                    if wire[*sink] > 0.0 {
                        let node = route
                            .and_then(|r| r.moved.iter().find(|(m, _)| m == sink))
                            .map(|(_, node)| *node)
                            .or_else(|| {
                                placement
                                    .site_of(pin.instance)
                                    .and_then(|site| graph.sites[site].pin(&pin.role))
                            });
                        text.push_str(&format!(
                            "connection {:.3} {} {}.{} {}\n",
                            wire[*sink],
                            signal.sinks.len(),
                            netlist.instances[pin.instance].name,
                            pin.role,
                            node.map_or_else(|| "-".to_owned(), |n| graph.wire(n).full_name())
                        ));
                    }
                }
            }
            // And what the placement believed of each connection and
            // endpoint, beside what the route made of it: see
            // `placement_estimate_lines`.
            if let Some(unplaced) = &unplaced_timing {
                let placer = reticle::fpga::place::PlaceTiming {
                    local: placement_report.local.clone(),
                    ..unplaced.clone()
                };
                text.push_str(&placement_estimate_lines(
                    &netlist,
                    &graph,
                    &placement,
                    &routing,
                    &placer,
                    paths,
                    &wire,
                    &domains,
                    options.wire_curve.as_ref(),
                ));
            }
            text.push_str(&io_register_connections(
                &netlist, &graph, &placement, &wire,
            ));
            text.push_str(&hold_report(&netlist, &wire));
            text.push_str(&clock_paths(
                &netlist, &graph, &placement, &routing, delays, &wire,
            ));
            std::fs::write(file, text).map_err(|e| format!("cannot write `{file}`: {e}"))?;
        }
        // Each pad's own paths, which a bus needs every one of in time.
        let pads = reticle::fpga::place::pad_paths(&netlist, paths, &wire);
        let mut late: Vec<&reticle::fpga::place::PadPath> =
            pads.iter().filter(|p| p.latest > p.required).collect();
        late.sort_by(|a, b| (b.latest - b.required).total_cmp(&(a.latest - a.required)));
        eprintln!(
            "note: pads' own paths: {} in time, {} late",
            pads.len() - late.len(),
            late.len()
        );
        for pad in &late {
            let pin = pad
                .pin
                .map_or(String::new(), |p| format!(".{}", netlist.pins[p].role));
            eprintln!(
                "    {}{pin} {} {}: {:.2} ns of {:.2}",
                netlist.instances[pad.instance].name,
                if pad.inward { "into" } else { "out of" },
                domains.get(pad.domain).map_or("?", String::as_str),
                pad.latest,
                pad.required
            );
        }
        // Where the time goes on each domain's latest path, when it is
        // late: each pin with its arrival, and an input's connection.
        for (domain, ((name, ps), period)) in
            domains.iter().zip(&longest).zip(&paths.periods).enumerate()
        {
            #[allow(clippy::cast_precision_loss, reason = "picoseconds to nanoseconds")]
            if (*ps as f64) / 1000.0 <= *period {
                continue;
            }
            // The path furthest past what it is allowed, which is the
            // domain's longest unless a path into it is allowed less than
            // the period: from the clock's other edge, from a related clock,
            // or by a maximum delay.
            let late = reticle::fpga::place::late_paths(&netlist, paths, &wire, domain, 1);
            let (allowed, path) = match late.into_iter().next() {
                Some((required, path)) if (required - period).abs() > 0.0005 => {
                    (format!(", allowed {required:.2} ns"), path)
                }
                // With exceptions naming both ends the domain's latest
                // arrival may be of a path that is not timed: the late
                // path is the one to show.
                Some((_, path)) if !paths.between.is_empty() => (String::new(), path),
                _ => (
                    String::new(),
                    reticle::fpga::place::worst_path(&netlist, paths, &wire, domain),
                ),
            };
            eprintln!("note: {name}'s latest path, {} pins{allowed}:", path.len());
            let tile = |instance: usize| {
                placement
                    .site_of(instance)
                    .map(|site| graph.sites[site].tile)
            };
            let mut from = None;
            for step in &path {
                let pin = &netlist.pins[step.pin];
                let cell = &netlist.instances[step.instance].name;
                if pin.output {
                    eprintln!("    {:7.2} ns  {cell}.{}", step.arrival, pin.role);
                    from = tile(step.instance);
                } else {
                    let tiles = from
                        .zip(tile(step.instance))
                        .map_or(String::new(), |(a, b)| {
                            format!(", {} tiles", a.0.abs_diff(b.0) + a.1.abs_diff(b.1))
                        });
                    eprintln!(
                        "    {:7.2} ns  {cell}.{} (+{:.2} ns of connection{tiles})",
                        step.arrival, pin.role, step.wire
                    );
                }
            }
        }
        laps.lap("time the route");
    }
    // Every table a signal reached on another input than the one it was
    // mapped to gets the truth table, the connection and the netlist pin
    // that say so, before anything is checked or written from them.
    let moved_design;
    let design = if failure.is_none() {
        let mut swapped = design.clone();
        let tables = reticle::fpga::xray::apply_lut_moves(
            &mut swapped,
            top,
            &mut netlist,
            &graph,
            &placement,
            &routing,
        )?;
        if tables > 0 {
            eprintln!("note: {tables} lookup table(s) take their inputs on other pins than mapped");
        }
        moved_design = swapped;
        &moved_design
    } else {
        design
    };
    // The design the bitstream is generated from, as structural Verilog:
    // its lookup tables paired and their inputs where the router put them,
    // which is what simulating it checks and the netlist written before
    // placement cannot.
    if let Some(path) = args.option("routed-netlist") {
        let vendor = reticle::fpga::export_vendor(design, top, device, constraints)
            .map_err(|e| e.to_string())?;
        std::fs::write(path, vendor.verilog).map_err(|e| format!("cannot write `{path}`: {e}"))?;
    }

    // The router says it connected every sink; this walks each sink back
    // through the pips the design was given and checks that it really did,
    // and that the signal it arrives from is the one the netlist names.
    // The ECP5 path has done this since it was written; this one had not,
    // and a routed design that computes nothing is exactly what it is for.
    // A route that failed above has nothing to check.
    if failure.is_none() {
        let problems = routing.verify(&netlist, &graph, &placement);
        if !problems.is_empty() {
            return Err(format!(
                "the routing does not implement the netlist, so nothing was written: {}",
                problems.join("; ")
            ));
        } // Two signals on one piece of metal pass the check above, because
        // each route is valid on its own. See `route::physical_nodes`.
        let shorts = routing.shorts(&netlist, &graph);
        if !shorts.is_empty() {
            return Err(format!(
                "{} wire(s) carry two signals, which on the part would short them, so nothing \
                 was written: {}",
                shorts.len(),
                shorts
                    .iter()
                    .take(8)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
    }

    // A clock that came through general routing routes, verifies and
    // configures, and its skew is nobody's model: on a Basys 3 it was a
    // hold violation that made a shift register skip. Refusing is what
    // makes `clock_node_costs`' preference a guarantee.
    let clocks = fabric.clock_network_use(&netlist, &placement, &graph, &routing);
    if failure.is_none() && !clocks.off_network.is_empty() {
        let mut named = clocks.off_network.clone();
        let more = named.len().saturating_sub(8);
        named.truncate(8);
        return Err(format!(
            "{} clock pin(s) a global buffer drives were reached through general interconnect \
             instead of the global clock network, so nothing was written: {}{}. The route exists \
             and the bitstream would configure it; what it would not do is control skew, and on \
             this family that has been a hold violation on a part. See docs/fpga-xray.md",
            clocks.off_network.len(),
            named.join(", "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            }
        ));
    }

    // What Vivado needs to time this implementation with its own timer. See
    // `xray::vivado`.
    if let (Some(path), None) = (args.option("vivado-placement"), &failure) {
        let written = reticle::fpga::xray::vivado_implementation(
            design,
            top,
            &db.tiles(&files).map_err(|e| e.to_string())?,
            &netlist,
            &graph,
            &placement,
            &routing,
        )
        .map_err(|e| e.to_string())?;
        let [placement_file, verilog_file, xdc_file, routes_file] = vivado_placement_files(path);
        let write = |file: std::path::PathBuf, text: &str| {
            std::fs::write(&file, text)
                .map_err(|e| format!("cannot write `{}`: {e}", file.display()))
        };
        write(placement_file, &written.placement)?;
        write(verilog_file, &written.verilog)?;
        // A bank whose referenced input this flow gives the internal reference
        // says so, or Vivado takes it from the bank's `VREF` balls. See
        // `xray::internal_references`.
        let mut xdc = constraints.write_xdc(device);
        for (bank, millivolts) in
            reticle::fpga::xray::internal_references(design, top, &netlist, device)
        {
            if !constraints.internal_vref.iter().any(|(b, ..)| *b == bank) {
                xdc.push_str(&format!(
                    "set_property INTERNAL_VREF {:.3} [get_iobanks {bank}]
",
                    f64::from(millivolts) / 1000.0
                ));
            }
        }
        write(xdc_file, &xdc)?;
        write(routes_file, &written.routes)?;
        eprintln!(
            "note: wrote {path}, its netlist, its constraints and its routes: {} cell(s), {} \
             route(s)",
            written.cells, written.nets
        );
    }

    let mut tiles = bitstream::generate(
        design,
        top,
        &fabric.arch,
        &graph,
        &netlist,
        &placement,
        &routing,
    )
    .map_err(|e| e.to_string())?;
    // A lookup table a flip-flop's data passes through beside the table's own
    // function keeps that function in its upper half only. See `xray::thru`.
    fabric.configure_route_throughs(&graph, &placement, &routing, &mut tiles)?;
    // A global clock's rebuffer enables at the ends of the segments its
    // route does not cross, which no pip carries. See `xray::clock_rules`.
    let clock_bits = fabric
        .enable_global_clocks(&graph, &routing, &mut tiles)
        .map_err(|e| e.to_string())?;
    // Every pad for its own standard, drive, slew and pull, read off the
    // buffer's attributes once placement says which pad it is on. See
    // `xray::io`.
    let pads = fabric
        .configure_io(design, top, &graph, &netlist, &placement, &mut tiles)
        .map_err(|e| e.to_string())?;
    // A PLL's registers are computed from its parameters and from whether
    // its reset was routed. See `XrayFabric::configure_clock_managers`.
    let pll_bits = fabric
        .configure_clock_managers(
            design,
            top,
            &graph,
            &netlist,
            &placement,
            &constraints
                .clocks
                .iter()
                .map(|c| (c.net.clone(), c.period_ns))
                .collect(),
            &mut tiles,
        )
        .map_err(|e| e.to_string())?;
    // A `BUFGCE` or `BUFGMUX` is a `BUFGCTRL` whose control inverters
    // depend on what was routed to it. See `xray::bufg`.
    fabric
        .configure_global_buffers(design, top, &graph, &netlist, &placement, &mut tiles)
        .map_err(|e| e.to_string())?;
    // And one in a clock row or beside a bank. See `xray::regional`.
    fabric
        .configure_regional_buffers(
            design, top, &graph, &netlist, &placement, &routing, &mut tiles,
        )
        .map_err(|e| e.to_string())?;
    // An `IDDR` or `ODDR` beside its pad, the same way. See `xray::iologic`.
    fabric
        .configure_io_logic(design, top, &graph, &netlist, &placement, &mut tiles)
        .map_err(|e| e.to_string())?;
    // Its `OCLKM` from the clock its `OCLK` takes, as Vivado drives it. See
    // `XrayFabric::drive_output_clock_mirrors`.
    let clock_mirrors = fabric
        .drive_output_clock_mirrors(&graph, &routing, &mut tiles)
        .map_err(|e| e.to_string())?;
    // A configuration primitive's parameters, and what it asks of the stream,
    // which is then held to what the options ask. See `xray::config`.
    let config_use = fabric
        .configure_config(design, top, &graph, &netlist, &placement, &mut tiles)
        .map_err(|e| e.to_string())?;
    bit_options.set_design(config_use);
    bit_options.check().map_err(|e| e.to_string())?;
    // And an input delay beside its pad. See `xray::idelay`.
    fabric
        .configure_io_delays(design, top, &graph, &netlist, &placement, &mut tiles)
        .map_err(|e| e.to_string())?;
    // A block RAM's modes, and a value on every input the design leaves
    // alone: an undriven interconnect input reads one on this family. See
    // `xray::bram`.
    let block_rams = if failure.is_none() {
        // The plan the route was made around, of the placement kept: the
        // same placement gives the same plan.
        let tie_plan = fabric
            .plan_ties(design, top, &graph, &netlist, &placement)
            .map_err(|e| e.to_string())?;
        fabric
            .configure_block_rams(
                design, top, &graph, &netlist, &placement, &routing, &tie_plan, &mut tiles,
            )
            .map_err(|e| e.to_string())?
    } else {
        Default::default()
    };
    // A clock row's `BUFHCLK<n>_USED` for each `BUFHCE` in use, and what of
    // either clock rule falls in a tile the region did not load. See
    // `xray::clock_rules`.
    let mut beyond = fabric
        .clock_rule_bits(&graph, &routing, &mut tiles)
        .map_err(|e| e.to_string())?;
    // And a clock manager's row bit for its DRP's writes. See
    // `XrayFabric::clock_manager_row_bits`.
    beyond.extend(
        fabric
            .clock_manager_row_bits(&graph, &netlist, &placement, &mut tiles)
            .map_err(|e| e.to_string())?,
    );
    let mut frames = xc7::frames_from_bitstream(&fabric.part, &tiles, &fabric.frames)
        .map_err(|e| e.to_string())?;
    fabric
        .set_beyond_region(&mut frames, &beyond)
        .map_err(|e| e.to_string())?;
    // A multi-region buffer's bits in each row it drives, which no tile's
    // window holds. See `XrayFabric::set_bufmr_row_bits`.
    fabric
        .set_bufmr_row_bits(&mut frames, &graph, &netlist, &placement)
        .map_err(|e| e.to_string())?;
    // What `write_bitstream` adds that no netlist asks for: pads, configuration
    // tile bits, then each frame's ECC.
    db.finish_io_banks(
        &files,
        &mut frames,
        &fabric.io_banks(design, top, &graph, &netlist, &placement),
    )
    .map_err(|e| e.to_string())?;
    db.finish_frames(&files, &mut frames, &bit_options)
        .map_err(|e| e.to_string())?;
    // A distributed RAM's contents are left out of its frame's ECC, as
    // Vivado leaves them out: see `xc7::wanted_ecc_without`.
    let dynamic = fabric.dynamic_table_bits(&graph, &netlist, &placement, &tiles);
    let frames = frames.with_ecc_without(&dynamic);
    // Every set bit read back through the database, as the ECP5 flow
    // does: a bit nothing names is a bit nobody can account for. And the
    // arcs those bits select must be the ones the router chose and the
    // block RAM ties added, exactly; a routed design that does not say
    // what it was routed to is not written.
    let decoded = db.decode(&files, &frames).map_err(|e| e.to_string())?;
    laps.lap("decode it back");
    if failure.is_none() {
        let (extra, lost) = db
            .arc_differences(
                &files,
                &fabric.arch,
                &graph,
                &routing,
                &[block_rams.tie_pips.as_slice(), &clock_mirrors].concat(),
                &decoded,
            )
            .map_err(|e| e.to_string())?;
        if !extra.is_empty() || !lost.is_empty() {
            let first: Vec<String> = extra
                .iter()
                .take(8)
                .map(|a| format!("{a} (selected, not chosen)"))
                .chain(
                    lost.iter()
                        .take(8)
                        .map(|a| format!("{a} (chosen, not selected)")),
                )
                .collect();
            return Err(format!(
                "the bits of this bitstream do not select the connections the router chose, so \
                 nothing was written: {} arc(s) selected and not chosen, {} chosen and not \
                 selected: {}",
                extra.len(),
                lost.len(),
                first.join(", ")
            ));
        }
    }
    // And every lookup table, a way through one included, decodes to what was
    // placed and routed there: a way is in no netlist, so this is what accounts
    // for its bits. See `XrayDatabase::check_route_throughs`.
    let throughs = if failure.is_none() {
        db.check_route_throughs(
            &db.tiles(&files).map_err(|e| e.to_string())?,
            &graph,
            design,
            top,
            &netlist,
            &placement,
            &routing,
            &decoded,
        )
        .map_err(|e| {
            format!(
                "a lookup table of this bitstream does not decode as it was placed and routed, \
                 so nothing was written: {e}"
            )
        })?
    } else {
        Default::default()
    };

    let name = design.modules[top].name.as_str();
    let header = BitHeader::new(
        bit_options.design_field(name),
        fabric
            .part
            .name
            .trim_start_matches("xc")
            .trim_end_matches("-1"),
    );
    // A design that is not fully routed is a failed build, and the
    // bitstream it would produce configures less than the design asks for:
    // loaded on a part the device still shows DONE and nothing works, which
    // looks like a hardware fault (issue #17). So nothing is written to the
    // user's path unless every signal with a reader is routed. The decode
    // report below still reads the `frames` held in memory, so a build that
    // did not route can still be inspected; what it cannot do is leave a
    // `.bit` or `.bin` behind that something later mistakes for the design.
    //
    // A signal nobody reads — a carry chain's per-bit carry outs, mostly —
    // is not one the router owes a path, so it is not counted against it.
    let routable = netlist.routable().len();
    let fully_routed = routed >= routable;
    let bytes = xc7::write_bit_with(&header, &fabric.part, &frames, &bit_options)
        .map_err(|e| e.to_string())?;
    if fully_routed {
        std::fs::write(path, &bytes).map_err(|e| format!("cannot write `{path}`: {e}"))?;
        write_xc7_side_files(args, &header, path, &bytes)?;
        if args.flag("logic-location-file") {
            let text = db
                .logic_location_text(&files, &fabric.part, &graph, &netlist, &placement)
                .map_err(|e| e.to_string())?;
            let ll = xc7_side_file(path, "ll");
            std::fs::write(&ll, text).map_err(|e| format!("cannot write `{ll}`: {e}"))?;
        }
    }
    laps.lap("configure and write");

    let mut note = String::new();
    note.push_str(&fabric.stats.to_text());
    if packing.carries > 0 {
        note.push_str(&format!("note: {}", packing.to_text()));
    }
    if fully_routed {
        note.push_str(&format!(
            "note: wrote {path}, {} byte(s), {} frame(s), {} configuration bit(s) set\n",
            bytes.len(),
            fabric.part.layout.frames(),
            frames.ones()
        ));
    } else {
        note.push_str(&format!(
            "note: did not write {path}: the design is not fully routed, so no .bit or .bin \
             was emitted ({} frame(s), {} configuration bit(s) would have been set)\n",
            fabric.part.layout.frames(),
            frames.ones()
        ));
    }
    note.push_str(&format!(
        "note: {} instance(s) placed on real sites, {} held at a package pin, \
         {} pin(s) the fabric gives no wire\n",
        netlist.instances.len(),
        placement_report.fixed,
        placement_report.off_fabric
    ));
    note.push_str(&format!(
        "note: {routed} of {routable} signal(s) with a reader routed\n"
    ));
    if clock_bits > 0 {
        note.push_str(&format!(
            "note: {clock_bits} global clock rebuffer enable bit(s) over the column\n"
        ));
    }
    if clocks.on_network > 0 {
        note.push_str(&format!(
            "note: {} of {} clock pin(s) a global buffer drives arrived on the global clock \
             network\n",
            clocks.on_network,
            clocks.on_network + clocks.off_network.len()
        ));
    }
    if clocks.unbuffered > 0 {
        note.push_str(&format!(
            "warning: {} clock pin(s) driven by a clock no global buffer drives, so through \
             general interconnect with unmodelled skew\n",
            clocks.unbuffered
        ));
    }
    if pads > 0 {
        note.push_str(&format!(
            "note: {pads} pad bit(s) set for the io standards, drives and pulls the buffers ask for\n"
        ));
    }
    if pll_bits > 0 {
        note.push_str(&format!(
            "note: {pll_bits} PLL register bit(s); a PLL from this flow has locked on a \
             Basys 3 and been counted at its asked-for ratio, and its two CMT tiles \
             have no segbits file so their bits do not decode back\n"
        ));
    }
    note.push_str(&block_rams.to_text());
    note.push_str(&throughs.to_text());
    if let Some(reason) = &failure {
        note.push_str(&format!("warning: the router gave up: {reason}\n"));
    }
    note.push_str(&format!("note: {}", decoded.to_text()));
    if failure.is_none() {
        note.push_str(
            "note: the interconnect arcs those bits select are exactly the ones the router \
             chose and the block RAM ties added\n",
        );
    }
    if decoded.unexplained > 0 {
        note.push_str(
            "warning: some set bits name no feature of the database; the bitstream holds \
             configuration nobody can account for\n",
        );
    }
    // A design that is not fully routed is a failed build, so no bitstream
    // was written (see the write above); nothing should take a partial
    // configuration for the design, and four of the language corpus's
    // designs were taken for built because this was a warning on a build
    // that exited 0. Earlier this flow wrote the `.bit` anyway "to be
    // looked at" — loaded on a part it configured, raised DONE and did
    // nothing, which read as a hardware fault (issue #17), so now the file
    // is withheld and `--decode` has the in-memory report instead.
    let unrouted = (routed < routable).then(|| {
        let why = failure.as_deref().map_or_else(String::new, |reason| {
            format!(" (the router gave up: {reason})")
        });
        format!(
            "the design is NOT FULLY ROUTED: {routed} of {routable} signal(s) with a reader \
             routed{why}. A signal with no path contributes nothing to the bitstream, which \
             would configure less than the design asks for, so no bitstream was written to \
             `{path}`. `docs/fpga-xray.md` lists the bel pins and site paths this flow \
             knows about; a signal that needs one it does not is the usual reason."
        )
    });
    note.push_str(
        "note: two designs from this flow have been loaded into a part, both on a \
         Basys 3, and a person watched both work: a lookup table and three \
         pins, and a clocked counter. Nothing larger has been tried on a part; \
         a carry chain places and routes but has not. See docs/fpga-xray.md.\n",
    );
    Ok((note, unrouted))
}

/// `reticle emit`: write the design in another format.
fn emit_cmd(args: &Args) -> Result<Outcome, ArgError> {
    let name = args.option("format").unwrap_or("verilog");
    let Some(format) = Format::from_name(name) else {
        return Ok(Outcome::Usage(format!(
            "`--format {name}` is not one of verilog, vhdl, json, blif, edif"
        )));
    };
    let (design, _map) = match load_design(args)? {
        Ok(pair) => pair,
        Err(outcome) => return Ok(outcome),
    };
    match emit::emit(&design, format) {
        Ok(text) => {
            if let Err(message) = write_out(args.option("output"), &text) {
                eprintln!("error: {message}");
                return Ok(Outcome::Failed);
            }
            Ok(Outcome::Ok)
        }
        Err(err) => {
            eprintln!("error: {err}");
            Ok(Outcome::Failed)
        }
    }
}

/// `reticle sim`: run the design and print what it says.
fn sim(args: &Args) -> Result<Outcome, ArgError> {
    use reticle::sim::{SimOptions, Simulator, Status};

    let until = args.u64_option("until")?;
    let seed = args.u64_option("seed")?;
    if let Some(name) = args.option("device")
        && reticle::fpga::target(name).is_none()
    {
        let known: Vec<&str> = reticle::fpga::builtin_devices()
            .devices()
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        return Ok(Outcome::Usage(format!(
            "unknown device `{name}`; known devices are {}",
            known.join(", ")
        )));
    }
    let (design, mut map) = match load_design_for_simulation(args)? {
        Ok(pair) => pair,
        Err(outcome) => return Ok(outcome),
    };

    let mut options = SimOptions {
        top: args.option("top").map(str::to_string),
        coverage: args.option("coverage").is_some(),
        // Without this every `$readmemh` fails: the simulator performs no
        // I/O of its own and reads files only through a provider.
        files: Some(Box::new(DiskFiles::for_sources(args.positionals()))),
        ..SimOptions::default()
    };
    if let Some(seed) = seed {
        options.seed = seed;
    }

    let mut sim = match Simulator::new(&design, options) {
        Ok(sim) => sim,
        Err(mut errors) => {
            report(&mut errors, &map);
            return Ok(Outcome::Failed);
        }
    };
    // Assertions are added before the run so they see every clock edge.
    let mut assertions: Vec<String> = Vec::new();
    if let Some(text) = args.option("assert") {
        assertions.push(text.to_string());
    }
    if let Some(path) = args.option("assert-file") {
        match std::fs::read_to_string(path) {
            Ok(text) => assertions.extend(
                text.lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty() && !line.starts_with('#'))
                    .map(str::to_string),
            ),
            Err(err) => {
                eprintln!("error: cannot read `{path}`: {err}");
                return Ok(Outcome::Failed);
            }
        }
    }
    if !assertions.is_empty() {
        // The text came from the command line, not a file in the map, so
        // give it a span into a synthetic source so errors still render.
        let mut added = Diagnostics::new();
        let joined = assertions.join("\n");
        let id = match map.add("<--assert>".to_string(), joined.clone()) {
            Ok(id) => id,
            Err(err) => {
                eprintln!("error: cannot hold the assertion text: {err}");
                return Ok(Outcome::Failed);
            }
        };
        let mut at = 0u32;
        for text in &assertions {
            let len = u32::try_from(text.len()).unwrap_or(0);
            let span = reticle::source::Span::new(id, at, at + len);
            at += len + 1;
            if let Err(diag) = sim.add_assertion_text(text, span) {
                added.push(diag);
            }
        }
        if report(&mut added, &map) {
            return Ok(Outcome::Failed);
        }
    }

    if args.flag("interactive") {
        return Ok(interactive(sim));
    }

    let dump = args.option("vcd");
    if dump.is_some() {
        sim.enable_vcd();
    }
    // The FST capture records through the change callbacks, so it has to be
    // installed before the run and handed back at dump time.
    let fst = args.option("fst").map(|path| (path, sim.enable_fst()));

    match until {
        Some(time) => sim.run_until(time),
        None => sim.run(),
    }

    print!("{}", sim.output());
    let mut messages = sim.take_messages();
    let mut failed = report(&mut messages, &map);

    if sim.assertion_count() > 0 {
        let mut broken = 0usize;
        for result in sim.assertion_results() {
            let verdict = if result.kind == reticle::sim::assertion::property::DirectiveKind::Cover
            {
                format!("{} match(es)", result.passes)
            } else if result.failures > 0 {
                broken += 1;
                format!("FAILED {} time(s)", result.failures)
            } else {
                format!("held over {} attempt(s)", result.attempts)
            };
            eprintln!("  {}: {verdict}", result.name);
        }
        if broken > 0 {
            failed = true;
        }
    }

    if let Some(path) = args.option("coverage") {
        match sim.coverage() {
            Some(report_) => {
                let text = if path.ends_with(".info") {
                    report_.to_lcov(&map)
                } else {
                    report_.render(&map)
                };
                if let Err(message) = write_out(Some(path), &text) {
                    eprintln!("error: {message}");
                    return Ok(Outcome::Failed);
                }
            }
            None => eprintln!("warning: the run collected no coverage"),
        }
    }

    if let Some(path) = dump {
        let mut text = String::new();
        if sim.dump_vcd(&mut text).is_err() {
            eprintln!("error: could not render the waveform");
            return Ok(Outcome::Failed);
        }
        if let Err(message) = write_out(Some(path), &text) {
            eprintln!("error: {message}");
            return Ok(Outcome::Failed);
        }
    }

    if let Some((path, capture)) = fst {
        let mut bytes = Vec::new();
        if sim.dump_fst(&capture, &mut bytes).is_err() {
            eprintln!("error: could not render the FST waveform");
            return Ok(Outcome::Failed);
        }
        if let Err(err) = std::fs::write(path, &bytes) {
            eprintln!("error: cannot write `{path}`: {err}");
            return Ok(Outcome::Failed);
        }
    }

    if !args.flag("quiet") {
        let reason = match (sim.status(), until) {
            (Status::Finished, _) => "finished",
            (Status::Stopped, _) => "stopped at $stop",
            (Status::Running, Some(_)) => "reached the time limit",
            (Status::Running, None) => "ran out of events",
        };
        eprintln!("note: {reason} at time {}", sim.time());
    }
    Ok(if failed { Outcome::Failed } else { Outcome::Ok })
}

/// `reticle timing`: slack over the netlist, and crossing analysis.
fn timing(args: &Args) -> Result<Outcome, ArgError> {
    use reticle::fpga::Constraints;
    use reticle::timing::cdc::analyze_cdc_with;
    use reticle::timing::delay::{DelayModel, FpgaModel, UnitModel};
    use reticle::timing::graph::flatten_for_timing;
    use reticle::timing::sta::{TimingOptions, TimingSpec, analyze_with};

    let paths = args.u32_option("paths")?;
    let period = match args.option("period") {
        None => 10.0_f64,
        Some(text) => match text.parse::<f64>() {
            Ok(value) if value > 0.0 => value,
            _ => {
                return Ok(Outcome::Usage(format!(
                    "`--period {text}` is not a positive number of nanoseconds"
                )));
            }
        },
    };

    let (mut design, mut map) = match load_design(args)? {
        Ok(pair) => pair,
        Err(outcome) => return Ok(outcome),
    };

    // Timing needs the cell form, so synthesise unless the design already
    // has one. A design still holding processes has no arcs to walk.
    let mut diags = Diagnostics::new();
    let has_processes = design.modules.iter().any(|(_, m)| !m.processes.is_empty());
    if has_processes {
        let options = synth_options(args.positionals());
        reticle::synth::run(&mut design, &options, &mut diags);
        if report(&mut diags, &map) {
            return Ok(Outcome::Failed);
        }
    }

    let top = match args.option("top") {
        Some(name) => match named_top(&design, name) {
            Some(id) => id,
            None => return Ok(Outcome::Usage(format!("no module named `{name}`"))),
        },
        None => match design.top {
            Some(id) => id,
            None => {
                return Ok(Outcome::Usage(
                    "the design names no top module; pass --top".into(),
                ));
            }
        },
    };

    let module = match flatten_for_timing(&design, top) {
        Ok(module) => module,
        Err(mut errors) => {
            report(&mut errors, &map);
            return Ok(Outcome::Failed);
        }
    };

    let mut diags = Diagnostics::new();
    let mut constraints = Constraints::new();
    if let Some(path) = args.option("constraints") {
        // An XDC's queries answer from the source, and by this point it has
        // been synthesised away.
        if extension(path).as_deref() == Some("xdc") {
            return Ok(Outcome::Usage(format!(
                "`reticle timing` reads an .rcf; `{path}` is an XDC, which `reticle fpga` reads"
            )));
        }
        let Some(id) = load(&mut map, path, &mut diags) else {
            report(&mut diags, &map);
            return Ok(Outcome::Failed);
        };
        let text = map.file(id).text().to_string();
        constraints = Constraints::parse(&text, id, &mut diags);
        if report(&mut diags, &map) {
            return Ok(Outcome::Failed);
        }
    }
    let spec = TimingSpec::from_constraints(&constraints);

    if args.flag("cdc") {
        let report_ = analyze_cdc_with(&module, &spec);
        print!("{}", report_.render_sources(&map));
        return Ok(if report_.has_errors() {
            Outcome::Failed
        } else {
            Outcome::Ok
        });
    }

    let mut options = TimingOptions {
        check_setup: !args.flag("hold"),
        check_hold: args.flag("hold"),
        default_period: period,
        ..TimingOptions::default()
    };
    if let Some(n) = paths {
        options.max_paths = n as usize;
    }

    // The delay numbers for a device family are placeholders, which the
    // report says; the unit model is honest about being a unit model.
    let fpga_model;
    let unit_model;
    let model: &dyn DelayModel = match args.option("device") {
        Some(_) => {
            fpga_model = FpgaModel::placeholders();
            &fpga_model
        }
        None => {
            unit_model = UnitModel::new();
            &unit_model
        }
    };

    let report_ = analyze_with(&module, &options, model, &spec);
    if args.flag("summary") {
        print!("{}", report_.render_summary());
    } else {
        print!("{}", report_.render_sources(&map));
    }
    Ok(if report_.has_violations() {
        Outcome::Failed
    } else {
        Outcome::Ok
    })
}

/// Serves `$readmemh` and friends from the filesystem.
///
/// The library never touches the disk, so it asks for files through this.
/// A relative path is tried against each of the directories the design's
/// sources came from, in order, and then the current directory, which is
/// how a simulator resolves `$readmemh("prog.hex")` written next to the
/// testbench that loads it.
struct DiskFiles {
    roots: Vec<std::path::PathBuf>,
}

impl DiskFiles {
    /// A provider rooted at the directories of `sources`.
    fn for_sources(sources: &[String]) -> DiskFiles {
        let mut roots: Vec<std::path::PathBuf> = Vec::new();
        for source in sources {
            let dir = Path::new(source)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
                .to_path_buf();
            if !roots.contains(&dir) {
                roots.push(dir);
            }
        }
        roots.push(std::path::PathBuf::from("."));
        DiskFiles { roots }
    }
}

impl reticle::sim::FileProvider for DiskFiles {
    fn read_file(&self, path: &str) -> Option<String> {
        let wanted = Path::new(path);
        if wanted.is_absolute() {
            return std::fs::read_to_string(wanted).ok();
        }
        self.roots
            .iter()
            .find_map(|root| std::fs::read_to_string(root.join(wanted)).ok())
    }

    /// The same search, for a file that is not text: the default would
    /// read it as UTF-8 and call a compressed chip database missing.
    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        let wanted = Path::new(path);
        if wanted.is_absolute() {
            return std::fs::read(wanted).ok();
        }
        self.roots
            .iter()
            .find_map(|root| std::fs::read(root.join(wanted)).ok())
    }
}

/// Synthesis options that can read the files a design names.
///
/// Synthesis turns `$readmemh` into a memory's initial contents, and like
/// the simulator it reads files only through a provider it is handed.
/// Without one a ROM loaded that way comes out of synthesis empty, with a
/// warning; every command that synthesises goes through here so none of
/// them forgets.
fn synth_options(sources: &[String]) -> reticle::synth::SynthOptions {
    reticle::synth::SynthOptions {
        files: Some(std::rc::Rc::new(DiskFiles::for_sources(sources))),
        ..reticle::synth::SynthOptions::default()
    }
}

/// `reticle lsp`: the language server over standard input and output.
fn lsp(args: &Args) -> Result<Outcome, ArgError> {
    if !args.positionals().is_empty() {
        return Ok(Outcome::Usage(
            "`lsp` takes no files; the editor opens them".into(),
        ));
    }
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    match reticle::lsp::stdio::serve(&mut input, &mut output) {
        Ok(()) => Ok(Outcome::Ok),
        Err(err) => {
            eprintln!("error: the language server stopped: {err}");
            Ok(Outcome::Failed)
        }
    }
}

/// Drives an interactive session from standard input.
///
/// Each line is one command. A prompt is written only when standard input
/// is a terminal, so the same command works from a script or a pipe
/// without prompts interleaved into the transcript.
fn interactive(sim: reticle::sim::Simulator<'_>) -> Outcome {
    use std::io::{BufRead, IsTerminal, Write};

    let mut session = reticle::sim::interactive::Session::new(sim);
    let prompt = std::io::stdin().is_terminal();
    let stdin = std::io::stdin();
    let mut failed = false;
    loop {
        if prompt {
            print!("reticle> ");
            let _ = std::io::stdout().flush();
        }
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(err) => {
                eprintln!("error: cannot read a command: {err}");
                return Outcome::Failed;
            }
        }
        match session.execute(&line) {
            Ok(response) => {
                let text = response.text();
                let text = text.trim_end_matches('\n');
                if !text.is_empty() {
                    println!("{text}");
                }
                if response.quit {
                    break;
                }
            }
            Err(err) => {
                // A mistyped command is not fatal at a prompt, but a script
                // that contained one should not report success.
                eprintln!("error: {err}");
                failed = true;
            }
        }
    }
    if failed { Outcome::Failed } else { Outcome::Ok }
}

/// `reticle verify`: bounded model checking, then induction.
fn verify(args: &Args) -> Result<Outcome, ArgError> {
    use reticle::formal::{InitMode, Verdict, VerifyOptions};

    let depth = args.u32_option("depth")?;
    let max_k = args.u32_option("max-k")?;
    let expected = args.u64_option("expect-asserts")?;
    let required = args.flag("require-asserts");
    if required && expected == Some(0) {
        return Ok(Outcome::Usage(
            "`--require-asserts` conflicts with `--expect-asserts 0`".into(),
        ));
    }
    let init = match args.option("init") {
        None => InitMode::Reset,
        Some("reset") => InitMode::Reset,
        Some("zero") => InitMode::Zero,
        Some("free") => InitMode::Free,
        Some(other) => {
            return Ok(Outcome::Usage(format!(
                "`--init {other}` is not one of reset, zero, free"
            )));
        }
    };

    let (design, map) = match load_design(args)? {
        Ok(pair) => pair,
        Err(outcome) => return Ok(outcome),
    };

    let module = match args.option("top") {
        Some(name) => match named_top(&design, name) {
            Some(id) => id,
            None => return Ok(Outcome::Usage(format!("no module named `{name}`"))),
        },
        None => match design.top {
            Some(id) => id,
            None => {
                return Ok(Outcome::Usage(
                    "the design names no top module; pass --top".into(),
                ));
            }
        },
    };

    // The checker reads one module; a module with instances in it, a
    // miter of two designs say, is checked inlined.
    let mut design = design;
    if !design.modules[module].instances.is_empty() {
        let flattened = design.flatten(module, &reticle::ir::FlattenOptions::default());
        if let Err(mut diags) = flattened {
            report(&mut diags, &map);
            return Ok(Outcome::Failed);
        }
    }

    if args.flag("lower-assertions") {
        // Work on the selected, inlined module only. Keep the property at
        // its source span and check it before synthesis optimisations.
        use reticle::synth::{Pass, proc::ProcLower};
        let mut diags = reticle::ir::validate::validate_module(&design.modules[module]);
        if !diags.has_errors() {
            let mut synth = synth_options(args.positionals());
            synth.lower_assertions = true;
            ProcLower::new(&synth).run(&mut design.modules[module], &mut diags);
        }
        if report(&mut diags, &map) {
            return Ok(Outcome::Failed);
        }
    }

    let mut options = VerifyOptions {
        init,
        ..VerifyOptions::default()
    };
    if let Some(depth) = depth {
        options.depth = depth;
    }
    if let Some(k) = max_k {
        options.max_k = k;
    }

    let mut report_ = reticle::formal::verify(&design, module, &options);
    // Count properties that actually reached the checker, including
    // separate instances. Covers and assumptions do not count.
    if !report_.diags.has_errors() {
        let count = report_.assert_count;
        let missing = match expected {
            Some(n) if n != count as u64 => Some(format!("exactly {n} assertions")),
            None if required && count == 0 => Some("at least one assertion".to_owned()),
            _ => None,
        };
        if let Some(wanted) = missing {
            report_.diags.push(
                Diagnostic::error(format!(
                    "expected {wanted} in `{}`, found {count}",
                    report_.module
                ))
                .with_label(design.modules[module].span, "checked module")
                .with_note("mark each one-bit property net with `formal_assert`".to_owned()),
            );
        }
    }
    // Do not announce a proof for an incomplete set. Preserve failures
    // and their counter-examples even if the count is also wrong.
    if !report_.diags.has_errors() || !report_.passed() {
        print!("{}", report_.render());
    }
    let failed = report(&mut report_.diags, &map);

    if let (Some(path), Some(trace)) = (args.option("trace"), report_.trace.as_ref()) {
        let vcd = trace.to_vcd(design.modules[module].name.as_str());
        if let Err(message) = write_out(Some(path), &vcd) {
            eprintln!("error: {message}");
            return Ok(Outcome::Failed);
        }
    }

    let refuted = matches!(report_.verdict, Verdict::Failed { .. } | Verdict::Unknown);
    Ok(if failed || refuted {
        Outcome::Failed
    } else {
        Outcome::Ok
    })
}

/// What the placement's estimate made of each connection and endpoint,
/// beside the routed estimate (`wire`), for `--timing-endpoints`.
///
/// `placer` is the timing the placement anneals by, its cells' figures
/// those it has before a site is known, and `paths` the same with each
/// cell's figures on its site (`xray::place_timing_on_sites`), which the
/// route is timed by. One line a connection:
///
/// `estimate <placement's ns> <routed ns> <dx> <dy> <fanout> <local>
/// <placement's criticality> <routed criticality> <driver kind>.<role>
/// <sink kind>.<role> <sink's inputs used> <the wire the route reached it on>`
///
/// and one an endpoint: `estimate_endpoint <clock> <placement's arrival>
/// <the same with the site's figures> <routed arrival> <required>
/// <cell>.<role>`, each arrival with its capture.
#[allow(clippy::too_many_arguments, reason = "a report of one build's pieces")]
fn placement_estimate_lines(
    netlist: &reticle::fpga::place::Netlist,
    graph: &reticle::fpga::arch::RoutingGraph,
    placement: &reticle::fpga::place::Placement,
    routing: &reticle::fpga::Routing,
    placer: &reticle::fpga::place::PlaceTiming,
    paths: &reticle::fpga::place::PlaceTiming,
    wire: &[f64],
    domains: &[String],
    curve: Option<&reticle::fpga::place::WireCurve>,
) -> String {
    use reticle::fpga::place::{endpoint_arrivals, estimated_wire, path_slack};
    let mut placer = placer.clone();
    placer.skew_from(placement);
    let estimate = estimated_wire(netlist, graph, placement, &placer);
    let (believed, _, _) = path_slack(netlist, &placer, &estimate);
    let (routed, _, _) = path_slack(netlist, paths, wire);
    let tile = |instance: usize| placement.site_of(instance).map(|s| graph.sites[s].tile);
    let mut text = String::new();
    for (index, signal) in netlist.signals.iter().enumerate() {
        let Some(driver) = signal.driver else {
            continue;
        };
        let Some(from) = tile(netlist.pins[driver].instance) else {
            continue;
        };
        let route = routing.route(index);
        let source = &netlist.pins[driver];
        for sink in &signal.sinks {
            let pin = &netlist.pins[*sink];
            let Some(to) = tile(pin.instance) else {
                continue;
            };
            if wire.get(*sink).copied().unwrap_or(0.0) <= 0.0 {
                continue;
            }
            let node = route
                .and_then(|r| r.moved.iter().find(|(m, _)| m == sink))
                .map(|(_, node)| *node)
                .or_else(|| {
                    placement
                        .site_of(pin.instance)
                        .and_then(|site| graph.sites[site].pin(&pin.role))
                });
            let used = netlist.instances[pin.instance]
                .pins
                .iter()
                .filter(|p| !netlist.pins[**p].output && netlist.pins[**p].signal.is_some())
                .count();
            text.push_str(&format!(
                "estimate {:.3} {:.3} {} {} {} {} {:.3} {:.3} {}.{} {}.{} {used} {}\n",
                estimate[*sink],
                wire[*sink],
                i64::from(to.0) - i64::from(from.0),
                i64::from(to.1) - i64::from(from.1),
                signal.sinks.len(),
                u8::from(placer.local.get(*sink).copied().unwrap_or(false)),
                believed.get(*sink).copied().unwrap_or(0.0),
                routed.get(*sink).copied().unwrap_or(0.0),
                netlist.instances[source.instance].kind,
                source.role,
                netlist.instances[pin.instance].kind,
                pin.role,
                node.map_or_else(|| "-".to_owned(), |n| graph.wire(n).full_name())
            ));
        }
    }
    let key =
        |(pin, domain, at, required): (usize, usize, f64, f64)| ((domain, pin), (at, required));
    let site_figures: std::collections::BTreeMap<(usize, usize), (f64, f64)> =
        endpoint_arrivals(netlist, paths, &estimate)
            .into_iter()
            .map(key)
            .collect();
    let after: std::collections::BTreeMap<(usize, usize), (f64, f64)> =
        endpoint_arrivals(netlist, paths, wire)
            .into_iter()
            .map(key)
            .collect();
    // And by the placement's own curve (`place::WireCurve`), when it has one.
    let curved: std::collections::BTreeMap<(usize, usize), (f64, f64)> = curve
        .map(|curve| {
            let wire = reticle::fpga::place::curved_wire(netlist, graph, placement, &placer, curve);
            endpoint_arrivals(netlist, &placer, &wire)
                .into_iter()
                .map(key)
                .collect()
        })
        .unwrap_or_default();
    for (pin, domain, at, _) in endpoint_arrivals(netlist, &placer, &estimate) {
        let (Some((sited, _)), Some((routed, required))) =
            (site_figures.get(&(domain, pin)), after.get(&(domain, pin)))
        else {
            continue;
        };
        let bent = curved.get(&(domain, pin)).map_or(at, |(a, _)| *a);
        text.push_str(&format!(
            "estimate_endpoint {} {at:.3} {sited:.3} {routed:.3} {required:.3} {}.{} {bent:.3}\n",
            domains.get(domain).map_or("?", String::as_str),
            netlist.instances[netlist.pins[pin].instance].name,
            netlist.pins[pin].role
        ));
    }
    text
}

/// The wires a routed connection takes from its driver to sink pin `sink`,
/// each with the delay its node adds, in picoseconds.
fn connection_wires(
    netlist: &reticle::fpga::Netlist,
    graph: &reticle::fpga::arch::RoutingGraph,
    placement: &reticle::fpga::place::Placement,
    routing: &reticle::fpga::Routing,
    node_delay: &[u32],
    sink: usize,
) -> Vec<(u32, String)> {
    let pin = &netlist.pins[sink];
    let (Some(signal), Some(site)) = (pin.signal, placement.site_of(pin.instance)) else {
        return Vec::new();
    };
    let Some(route) = routing.route(signal) else {
        return Vec::new();
    };
    let end = route
        .moved
        .iter()
        .find(|(moved, _)| *moved == sink)
        .map(|(_, node)| *node)
        .or_else(|| graph.sites[site].pin(&pin.role));
    let Some(end) = end else { return Vec::new() };
    let parent: std::collections::HashMap<_, _> = route
        .pips
        .iter()
        .map(|p| (graph.pip(*p).to, graph.pip(*p).from))
        .collect();
    let mut chain = vec![end];
    while let Some(from) = parent.get(chain.last().unwrap()) {
        chain.push(*from);
        if chain.len() > 10_000 {
            break;
        }
    }
    chain.reverse();
    chain
        .into_iter()
        .map(|node| {
            (
                node_delay.get(node as usize).copied().unwrap_or(0),
                graph.wire(node).full_name(),
            )
        })
        .collect()
}

/// For each clock, the route to the flip-flop it reaches latest: every
/// wire from the clock's source, with the delay each node adds, as the
/// router's delays have it. For `--timing-endpoints`, to tell a clock that
/// leaves the clock network from a model that charges the network too
/// much.
fn clock_paths(
    netlist: &reticle::fpga::Netlist,
    graph: &reticle::fpga::arch::RoutingGraph,
    placement: &reticle::fpga::place::Placement,
    routing: &reticle::fpga::Routing,
    node_delay: &[u32],
    wire: &[f64],
) -> String {
    let is_clock = |role: &str| role == "c" || role.contains("clk");
    let mut latest: std::collections::BTreeMap<usize, (f64, usize)> =
        std::collections::BTreeMap::new();
    for inst in &netlist.instances {
        if inst.kind != "ff" {
            continue;
        }
        for p in &inst.pins {
            let pin = &netlist.pins[*p];
            if pin.output || !is_clock(&pin.role) {
                continue;
            }
            if let Some(s) = pin.signal {
                let at = wire.get(*p).copied().unwrap_or(0.0);
                let e = latest.entry(s).or_insert((f64::NEG_INFINITY, *p));
                if at > e.0 {
                    *e = (at, *p);
                }
            }
        }
    }
    let mut text = String::new();
    for (signal, (at, sink)) in latest {
        let Some(route) = routing.route(signal) else {
            continue;
        };
        let pin = &netlist.pins[sink];
        let Some(end) = placement
            .site_of(pin.instance)
            .and_then(|site| graph.sites[site].pin(&pin.role))
        else {
            continue;
        };
        let parent: std::collections::HashMap<_, _> = route
            .pips
            .iter()
            .map(|p| (graph.pip(*p).to, graph.pip(*p).from))
            .collect();
        let mut chain = vec![end];
        while let Some(from) = parent.get(chain.last().unwrap()) {
            chain.push(*from);
            if chain.len() > 10_000 {
                break;
            }
        }
        chain.reverse();
        text.push_str(&format!(
            "clock route {} to {}.{}: {at:.2} ns over {} nodes\n",
            netlist.signals[signal].name,
            netlist.instances[pin.instance].name,
            pin.role,
            chain.len()
        ));
        for node in chain {
            text.push_str(&format!(
                "    {:6} ps  {}\n",
                node_delay.get(node as usize).copied().unwrap_or(0),
                graph.wire(node).full_name()
            ));
        }
    }
    text
}

/// Every connection out of a register in an IO tile's logic (`ddr_in`),
/// for `--timing-endpoints`: where it goes and what its wire takes,
/// late or not. The Husky Plus's ADC at 250 MHz read words whose upper
/// six bits were one sample and lower six the next on about half the
/// builds, with no path from an `IDDR` late by the model; these are the
/// connections to compare between a build that reads it right and one
/// that does not.
fn io_register_connections(
    netlist: &reticle::fpga::Netlist,
    graph: &reticle::fpga::arch::RoutingGraph,
    placement: &reticle::fpga::place::Placement,
    wire: &[f64],
) -> String {
    let tile = |instance: usize| {
        placement
            .site_of(instance)
            .map_or(String::from("?"), |site| {
                let (x, y) = graph.sites[site].tile;
                format!("{x},{y}")
            })
    };
    let mut text = String::new();
    for (index, inst) in netlist.instances.iter().enumerate() {
        if inst.kind != "ddr_in" {
            continue;
        }
        for pin in &inst.pins {
            let out = &netlist.pins[*pin];
            let Some(signal) = out.signal.filter(|_| out.output) else {
                continue;
            };
            for sink in &netlist.signals[signal].sinks {
                let to = &netlist.pins[*sink];
                text.push_str(&format!(
                    "io register {}.{} @{} -> {}.{} @{}: {:.2} ns\n",
                    inst.name,
                    out.role,
                    tile(index),
                    netlist.instances[to.instance].name,
                    to.role,
                    tile(to.instance),
                    wire.get(*sink).copied().unwrap_or(0.0)
                ));
            }
        }
    }
    text
}

/// A rough hold check of a routed 7-series design, for `--timing-endpoints`:
/// each clock's spread of arrival over the flip-flops it clocks, and every
/// path from a flip-flop to a flip-flop on the same clock, directly or
/// through one lookup table, whose data arrives before the capturing
/// clock's edge plus a hold time. Nothing in the flow times hold; this
/// says whether it would have anything to time. The clock-to-out, table
/// and hold figures are round numbers of the order of DS181's, not read
/// off it.
fn hold_report(netlist: &reticle::fpga::Netlist, wire: &[f64]) -> String {
    const CLOCK_TO_OUT: f64 = 0.3;
    const TABLE: f64 = 0.05;
    const HOLD: f64 = 0.1;
    // A block RAM's input hold, larger than a slice flip-flop's: of the
    // order of DS181's, not read off it.
    const BRAM_HOLD: f64 = 0.35;
    let is_clock = |role: &str| role == "c" || role.contains("clk");
    let at = |pin: usize| wire.get(pin).copied().unwrap_or(0.0);
    // Each flip-flop's and block RAM's clock signal and arrival. A block
    // RAM is only ever the capturing end below: its clock to out is two
    // nanoseconds, nothing a hold check of short paths needs.
    let clock: Vec<Option<(usize, f64)>> = netlist
        .instances
        .iter()
        .map(|inst| {
            if inst.kind != "ff" && inst.kind != "bram" && inst.kind != "bram36" {
                return None;
            }
            inst.pins
                .iter()
                .find(|p| !netlist.pins[**p].output && is_clock(&netlist.pins[**p].role))
                .and_then(|p| netlist.pins[*p].signal.map(|s| (s, at(*p))))
        })
        .collect();
    let mut text = String::new();
    let mut spread: std::collections::BTreeMap<usize, (f64, f64, usize)> =
        std::collections::BTreeMap::new();
    for (s, a) in clock.iter().flatten() {
        let e = spread
            .entry(*s)
            .or_insert((f64::INFINITY, f64::NEG_INFINITY, 0));
        *e = (e.0.min(*a), e.1.max(*a), e.2 + 1);
    }
    for (s, (lo, hi, n)) in &spread {
        text.push_str(&format!(
            "clock {}: {n} flip-flops, arrival {lo:.2} to {hi:.2} ns\n",
            netlist.signals[*s].name
        ));
    }
    // Paths, earliest first.
    let mut paths: Vec<(f64, String)> = Vec::new();
    let data_sinks = |signal: usize| netlist.signals[signal].sinks.iter().copied();
    for (launch, inst) in netlist.instances.iter().enumerate() {
        let Some((clk, arrive)) = clock[launch].filter(|_| inst.kind == "ff") else {
            continue;
        };
        for q in inst.pins.iter().filter(|p| netlist.pins[**p].output) {
            let Some(signal) = netlist.pins[*q].signal else {
                continue;
            };
            for sink in data_sinks(signal) {
                let pin = &netlist.pins[sink];
                let to = pin.instance;
                let first = arrive + CLOCK_TO_OUT + at(sink);
                let mut ends = Vec::new();
                if let Some((c, a)) = clock[to] {
                    if !is_clock(&pin.role) && c == clk {
                        ends.push((first, a, to, pin.role.clone()));
                    }
                } else if netlist.instances[to].kind == "lut" {
                    for out in netlist.instances[to]
                        .pins
                        .iter()
                        .filter(|p| netlist.pins[**p].output)
                    {
                        let Some(next) = netlist.pins[*out].signal else {
                            continue;
                        };
                        for end in data_sinks(next) {
                            let epin = &netlist.pins[end];
                            if let Some((c, a)) = clock[epin.instance]
                                && c == clk
                                && !is_clock(&epin.role)
                            {
                                ends.push((
                                    first + TABLE + at(end),
                                    a,
                                    epin.instance,
                                    epin.role.clone(),
                                ));
                            }
                        }
                    }
                }
                for (data, capture, end, role) in ends {
                    let hold = if matches!(netlist.instances[end].kind.as_str(), "bram" | "bram36")
                    {
                        BRAM_HOLD
                    } else {
                        HOLD
                    };
                    let slack = data - (capture + hold);
                    paths.push((
                        slack,
                        format!(
                            "{slack:6.2} ns  {} -> {}.{role} (data {data:.2}, clock {capture:.2})",
                            inst.name, netlist.instances[end].name
                        ),
                    ));
                }
            }
        }
    }
    paths.sort_by(|a, b| a.0.total_cmp(&b.0));
    let violated = paths.iter().filter(|p| p.0 < 0.0).count();
    text.push_str(&format!(
        "hold: {} path(s) of one table or none, {violated} with the data before the hold\n",
        paths.len()
    ));
    for (_, line) in paths.iter().take_while(|p| p.0 < 0.5) {
        text.push_str("    ");
        text.push_str(line);
        text.push('\n');
    }
    text
}

/// `reticle viewer`: render the design as a browsable static site.
fn viewer(args: &Args) -> Result<Outcome, ArgError> {
    use reticle::viewer::{ViewerOptions, render};

    let max_nodes = args.u64_option("max-nodes")?;
    let (mut design, map) = match load_design(args)? {
        Ok(pair) => pair,
        Err(outcome) => return Ok(outcome),
    };
    if let Some(top) = args.option("top") {
        match named_top(&design, top) {
            Some(id) => design.top = Some(id),
            None => return Ok(Outcome::Usage(format!("no module named `{top}`"))),
        }
    }
    if args.flag("synth") {
        let mut diags = Diagnostics::new();
        let options = synth_options(args.positionals());
        reticle::synth::run(&mut design, &options, &mut diags);
        if report(&mut diags, &map) {
            return Ok(Outcome::Failed);
        }
    }

    let mut options = ViewerOptions {
        comments: collect_comments(&map),
        schematics: !args.flag("no-schematic"),
        docs: !args.flag("no-doc"),
        sources: !args.flag("no-source"),
        ..ViewerOptions::default()
    };
    options.title = match (args.option("title"), design.top_module()) {
        (Some(title), _) => title.to_string(),
        (None, Some(top)) => format!("{} \u{2014} design reference", top.name),
        (None, None) => "Design reference".to_string(),
    };
    if let Some(names) = args.option("module") {
        options.only = names
            .split(',')
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect();
    }
    if let Some(n) = max_nodes {
        options.max_nodes = usize::try_from(n).unwrap_or(usize::MAX);
    }

    let site = render(&design, &map, &options);
    let dir = Path::new(args.option("output-dir").unwrap_or("viewer"));
    for (path, contents) in &site.files {
        let target = dir.join(path);
        if let Some(parent) = target.parent()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            eprintln!("error: cannot create `{}`: {err}", parent.display());
            return Ok(Outcome::Failed);
        }
        if let Err(err) = std::fs::write(&target, contents) {
            eprintln!("error: cannot write `{}`: {err}", target.display());
            return Ok(Outcome::Failed);
        }
    }
    if !args.flag("quiet") {
        eprintln!(
            "wrote {} page{}; open {}",
            site.len(),
            if site.len() == 1 { "" } else { "s" },
            dir.join("index.html").display()
        );
    }
    Ok(Outcome::Ok)
}

/// Lexes every HDL source in the map for its comments.
///
/// Neither frontend attaches comments to its tree; both keep them in a
/// side table the lexer fills, which is what the documentation view reads.
/// Re-lexing is cheap next to elaboration, and it keeps `load_design`
/// unchanged for every other command.
fn collect_comments(map: &SourceMap) -> reticle::viewer::Comments {
    let mut comments = reticle::viewer::Comments::new();
    for (id, file) in map.files() {
        match classify(file.name()) {
            Some(Input::Verilog) => {
                let dialect = extension(file.name())
                    .as_deref()
                    .and_then(reticle::verilog::Dialect::for_extension)
                    .unwrap_or_default();
                let mut diags = Diagnostics::new();
                let lexed =
                    reticle::verilog::Lexer::new(file.text(), id, dialect, &mut diags).run();
                comments.add_verilog(&lexed);
            }
            Some(Input::Vhdl) => {
                let mut diags = Diagnostics::new();
                let standard = reticle::vhdl::Standard::default();
                let lexed = reticle::vhdl::Lexer::new(file.text(), id, standard).lex(&mut diags);
                comments.add_vhdl(&lexed);
            }
            Some(Input::Rtl) | None => {}
        }
    }
    comments
}
