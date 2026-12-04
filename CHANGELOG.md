# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.0.10](https://github.com/KarpelesLab/reticle/compare/v0.0.9...v0.0.10) - 2026-12-04

### Added

- *(ip)* n64_rdp has the Z-buffer and dither
- *(ip)* MI's repeat mode in RTL, armed in n64_mi and written by n64_rdram_cpu
- *(ip)* n64_rdram stores the ninth bits, for the ports that have them
- *(ip)* n64_rdp has 2-cycle mode, image read and the blender
- *(ip)* n64_rdp samples a texture in 1-cycle mode
- *(ip)* n64_rdp has TMEM, the three loads and copy mode
- *(examples)* the n64 console on n64_rsp after its timing pass
- *(ip)* n64_rsp has the XBUS port, DMEM for the RDP beside a running core
- *(ip)* n64_rsp keeps its instruction in a register, and queues a second SP DMA
- *(examples)* the n64 console has the RDP's first stage, and fills a rectangle
- *(examples)* the n64 console's processor has its caches, and a line is one burst
- *(examples)* the n64 console has the RSP, boots a libdragon ROM's way, and runs in lockstep with the executor
- *(examples)* the n64 console takes the processor's FPU and the new sdram_burst
- *(examples)* the n64 console has a picture, sound and a controller
- *(ip)* n64_si, the Serial Interface with the PIF's RAM and a controller
- *(ip)* n64_ai, the Nintendo 64's Audio Interface
- *(ip)* n64_vi, the Nintendo 64's Video Interface without its filter
- *(examples)* n64, a console that boots a program out of SDRAM and prints
- *(ip)* n64_pi, the Nintendo 64's Parallel Interface
- *(ip)* n64_mi, the Nintendo 64's MIPS Interface
- *(ip)* n64_rdram, the Nintendo 64's RDRAM on SDRAM, and the RI registers
- *(ip)* n64_rdp has a pixel pipeline, the combiner in DSP48E1 and shade
- *(ip)* the H.264 decoder decodes CAVLC B slices with spatial direct prediction
- *(ip)* h264_mvpred predicts both lists and spatial direct vectors
- *(ip)* h264_dpb builds a B slice's two lists and its scale factors
- *(place)* --place-rounds best, a timing-driven placement that ends on its best round
- *(ip)* vr4300 has Status.RE, reverse endian in user mode
- *(ip)* h264_parse tokenises B slices coded with CAVLC
- *(ip)* n64_rdp, the RDP's first stage, held to the executor
- *(ip)* vr4300's bus says an access's size and low address bits
- *(ip)* vr4300 has the caches behind a parameter, held to the cache corpus
- *(ip)* the vr4300 model has the caches, and a corpus of them
- *(ip)* the H.264 decoder applies scaling matrices
- *(ip)* n64_rsp has SP DMA, through the console's RDRAM port
- *(ip)* n64_rsp, the RSP's core and vector unit, held to the executor
- *(snes)* the board can read and write battery RAM while it holds the console
- *(ip)* cpu5a22 has HDMA
- *(ip)* sdsp gets its echo, anomie's reading, and a voice memory in lookup tables
- *(xray)* the loaded region grows to fit the design, up to the whole die
- *(ip)* vr4300 has CP1, behind a parameter, held to the model
- *(ip)* a low-speed device behind the hub is reached through the transceiver's preamble mode
- *(ip)* usb_hid_host brings the sticks out, and reads usage ranges and the D-pad usages
- *(ip)* snes_apu holds sdsp behind $F2/$F3 and shares its RAM with it
- *(ip)* sdsp, the S-DSP's eight voices without its echo
- *(ip)* sdram_burst can have a refresh held off, and the console's ROM port uses it
- *(snes)* the cartridge on a ROM port, an SDRAM adapter for it, and the console routed
- *(snes)* the console is put together: cpu5a22, ppu5c77 and snes_apu on one clock
- *(ip)* ppu5c77 draws 512 dots a line: modes 5 and 6, pseudo-hi-res, interlace
- *(ip)* ppu5c77 draws modes 2, 3, 4 and 7, direct colour and mosaic
- *(ip)* the vr4300 model has CP1, and the executor's is held to it
- *(ip)* h264_inter applies explicit weighted prediction in P slices
- *(ip)* usb_hid_host, a game controller read over USB as wires
- *(ip)* usb_host_ulpi gains a pipe, low speed, a detach seen and one hub
- *(ip)* sd_host, an SD card host on the four-bit bus, read only
- *(ip)* cpu5a22, the rest of the Ricoh 5A22, and the skeleton of a console round it
- *(ip)* ppu5c77 draws sprites, windows, the sub screen and colour math
- *(ip)* ppu5c77, the SNES picture unit's register port and mode 0/1 backgrounds
- *(ip)* snes_apu without the DSP, and a loader written to the handshake
- *(ip)* spc700, the Sony SPC700 held to every cycle of 256 000 vectors

### Fixed

- *(ip)* n64_pi holds a written word for 256 clocks, and a console test measures why
- *(ip)* n64_pi moves PI_DRAM_ADDR and sizes blocks as n64-systemtest measures
- *(ip)* n64_pi keeps a written word readable for IO_HOLD clocks after its bus writes
- *(ip)* n64_rsp answers the processor in DMEM and IMEM while an SP DMA runs
- *(xray)* an unread carry lane keeps the bypass a flip-flop of it needs
- *(tools)* n64_systemtest_fetch.sh names its target directory
- *(xray)* a table leaves room for a flip-flop's way only with an input carrying nothing
- *(ip)* vr4300 drives a byte or halfword store as the register shifted into place
- *(examples)* the n64 console on the RSP as it now is
- *(xray)* a site the region's edge cuts from its interconnect is not placed on
- *(snes)* the picture trace is compared in LF on every platform
- *(xray)* a site kind the loaded region has none of is looked for further out
- *(xray)* a DSP48E1's operand with a register is timed at that register
- *(xray)* a region that holds the design is enough however often it was asked for
- *(snes)* the console asks for the picture unit and sound module the library now has
- *(ip)* vr4300 does nothing for a COP0 function that is no instruction
- *(ip)* usb_host_sie does not retry a refused SOF as a transaction

### Other

- *(ip)* n64_rdp with the Z-buffer and dither: what it draws, what it costs, what holds it
- *(ip)* depth's small print, for seven faults the lists missed
- *(snes)* the APU's deliberate faults are thirteen, ten in the RTL
- *(n64)* the lockstep check counts as time only what reads time, and the ROM passes it for 45 million clocks
- *(n64)* a value given to the executor in lockstep must be a reading of time
- *(n64)* 60 million clocks of n64-systemtest on the RTL console, and the hold that passes its decay test
- *(n64)* the console with the RDP's five stages and this branch's blocks is 38 793 LUT6
- *(n64)* n64-systemtest reaches its tests on the RTL console
- *(n64)* the lockstep run says what each patched value was on both machines
- *(n64)* the console routes at 14.57 and 14.74 ns on two seeds
- *(ip)* n64_vi works out a row's length over three clocks
- *(n64)* the RSP's XBUS port stays tied in the console, and why
- *(h264)* the token queue behind the parser
- *(ip)* h264_recon routes at 8.6 and 9.0 ns alone; the parser and h264_mvpred measured again
- *(ip)* three registers in h264_cabac where the parser's late paths crossed into it
- *(ip)* h264_tokin reads a segment's two sides a cycle before it compares them
- *(snes)* what the third-party ROMs said, and why the SPC700 ones stopped after one test
- *(snes)* Peter Lemon's ROMs may end in STP or WAI, and the SPC700 ones run on the sound module
- *(snes_apu)* the wait Peter Lemon's SPC700 ROMs run between tests
- *(snes)* the oracle lets go of the button, so cputest goes on after a failure
- *(snes)* Peter Lemon's CPUTest ROMs, their PASS and FAIL read from video RAM
- *(xray)* a flip-flop beside a carry lane nothing reads, and h264_recon's seed 2
- *(ip)* n64_rdp with the blender: what it draws, what it costs, what holds it
- *(ip)* the blender's small print, for five faults the lists missed
- *(ip)* n64_rdp with textures: what it draws, what it costs, what holds it
- where the console, decoder and flow work stood on 3 December 2026
- *(xray)* route_through_room names leaves_room without linking a private item
- *(n64)* the console with the RDP's third stage is 34 814 LUT6 and 26 DSP48E1
- *(ip)* the RDP's mapped netlist a case at a time, in the RTL's clocks
- *(ip)* the RDP's corpus on the netlist the flow maps it to
- *(xray)* h264_parse on three seeds, the whole die against the region the flow chooses
- *(n64)* the console meets 62.5 MHz on two seeds, 15.32 and 14.83 ns
- *(n64)* a byte and a halfword stored to SP memory and PIF RAM, in lockstep
- *(n64)* the ROM on the RTL agrees with the executor for five million steps
- *(n64)* the executor has MI's repeat mode, and the ROM's five tests of it pass
- *(ip)* n64_rsp's register port is registered both ways, and LTV's transposition is a flag
- *(n64)* the console's size with the RDP's second stage under it
- *(n64)* the megabyte passes, the cached console is late, and where the path runs
- *(n64)* the plan and the library list with both branches' facts
- *(n64)* the console with the RSP routes at 15.99 ns of 16
- *(n64)* the ROM's boot in lockstep, repeated on the RSP as it now is
- *(n64)* the megabyte test has a verdict: it passes
- *(n64)* the cache software can observe belongs inside the processor
- *(n64)* steps 4 and 5 as built, and what a board is given
- *(n64)* what building step 3 showed of the plan and its contracts
- *(sdram_burst)* the SDRAM model is a module other tests can use
- *(ip)* the footprint table after cpu5a22 registered the core's bus
- *(ip)* a crafted B stream and a random merge test for three faults that passed
- *(snes)* the whole console routes at 10.80 and 10.57 ns, and what it took
- *(snes)* the core two clocks behind its byte, the cycle's length and the sound decode registered
- *(ip)* cpu5a22 registers the core's address, data and strobes on their way out
- *(xray)* the N64 harness built again with the code as committed
- *(xray)* a --region without its clock row is given it, shown on blink
- *(xray)* no second route for a design half a period late
- *(snes)* what somebody else's test ROMs said, and the loader's owed verdict
- *(sim)* the compiled engine leaves out operations whose inputs did not change
- *(n64)* the executor test's excuse list, as rustfmt wants one entry
- *(ip)* vr4300 with its FPU and caches routes at 12 to 13 ns, and the account of Status.RE
- *(ip)* vr4300's units start from the decode, and the multiplicand is registered
- *(ip)* vr4300 judges an address's segment a state early, and registers the TLB match
- *(ip)* a crafted stream for the B-slice syntax libx264 never writes
- *(n64)* the RDP's pipeline rule by rule, and what a console holds of it
- *(n64)* the RDP model has its pixel pipeline, and a console's shade
- *(n64)* the RDP model has shade, and texture on a rectangle; the blender meets libdragon's constants
- *(n64)* 4 463 console pictures are the RDP model's: every triangle shape, and the ninth bits
- *(n64)* the executor's RDP against a console's framebuffers, 511 pictures of them
- *(n64)* the RDP's model as begun, what holds it, and the witnesses found
- *(n64)* the executor has an RDP: registers, every command, fill, copy and flat primitives
- *(ip)* vr4300's caches route at 15.8 ns, and the account of them
- *(fpga)* the same placement and route in fewer instructions
- *(fpga)* a DSP48E1 with one operand register is timed as having none
- *(ip)* the footprint table after cpu5a22 gained HDMA
- *(n64)* the executor has the processor's caches, and the ROM's nine pass
- *(ip)* n64_rsp is 8 600 lookup tables and 1.9 clocks an instruction
- *(ip)* n64_rsp is 16 800 lookup tables and routes at 15.7 ns
- *(snes)* somebody else's test ROMs run on the console, and say Success
- *(xray)* the whole decoder and a 72-block-RAM console, built with no region named
- *(ip)* the footprint table after cpu5a22 gained its quiet output
- *(n64)* the executor has the RSP, and the ROM's RSP tests pass on it
- *(ip)* vr4300 routed at 13.6 ns without its FPU and 14.2 ns with it
- *(ip)* the vr4300 FPU is 4 300 lookup tables, not 8 250
- *(ip)* the CP1 corpus lands on ties, and tininess is measured
- *(snes)* how a consumer gets 512 pixels a line from the picture unit
- *(snes)* pix_valid is twenty clocks behind its dot, and why
- *(ip)* cpu5a22 and sd_host join the footprint table and the mapped-equivalence proof
- *(n64)* the ROM fetch script says first that it changes the machine
- *(n64)* an executor that runs n64-systemtest as a ROM, in seconds
- *(ip)* sd_host's README, its place in the library, and its timing
- *(snes)* what the picture unit does about sprites and colour math, and who says so
- *(snes)* the picture unit's contract as built, and a line length that did not add up
- *(ip)* ppu5c77 is held to nine more planted faults, and one found a hole

## [0.0.9](https://github.com/KarpelesLab/reticle/compare/v0.0.8...v0.0.9) - 2026-12-01

### Added

- *(ip)* h264_dec, the H.264 decoder joined around a picture buffer manager
- *(ip)* h264_inter and h264_recon address frames through one frame_addr
- *(ip)* w65c816, a bus-cycle-accurate WDC 65C816 core
- *(nes)* a console that can run a test cartridge: sound unit, DMA, open bus, the NMOS opcodes
- *(ip)* h264_parse decodes CABAC I and P slices
- *(ip)* h264_recon takes the 8x8 transform and Intra_8x8
- *(ip)* vr4300, the N64 processor's integer core and CP0
- *(tools)* vr4300_model, the N64's processor as a program
- *(ip)* frame_scanout, a display frame reader for the H.264 decoder
- *(ip)* audio_out, a PCM output stage for aac_dec
- *(ip)* mp4_demux, an MP4 demultiplexer for h264_parse and aac_dec
- *(ip)* armv4t, an ARMv4T-compatible core
- *(tools)* a clean-room ARMv4T instruction-set model, and its stream generator
- *(ip)* h264_recon writes through sdram_burst's frame_addr
- *(ip)* h264_tokin reads h264_mvpred's MV token as documented
- *(ip)* h264_recon decodes tokens to SDRAM end to end
- *(ip)* h264_recon's deblocking filter over macroblocks
- *(ip)* h264_recon's intra prediction and picture construction
- *(ip)* h264_recon's deblocking filter, inverse transforms and scaling
- *(ip)* aac_dec, an AAC-LC decoder checked against its model and ffmpeg
- *(ip)* aac_dec's clean-room model, codebooks and bitstream parser
- *(ip)* h264_parse, the H.264 syntax parser
- *(ip)* sdram_burst, a burst SDRAM controller for the W9825G6KH
- *(tools)* CABAC, B slices and the 8x8 transform in the H.264 model
- *(tools)* a clean-room H.264 decoder model, bit-exact with ffmpeg, and its dumps
- *(ip)* h264_inter meets 100 MHz at -2, and both blocks' handshakes are registers
- *(ip)* h264_inter's reference cache keeps a valid bit per word
- *(ip)* h264_inter, quarter-sample luma and eighth-sample chroma motion compensation
- *(ip)* h264_mvpred, the motion vectors of H.264 clause 8.4.1 in the token stream
- *(fpga)* add the XC7A100T in the FGG484 package
- *(program)* reconnect across an Apollo re-enumeration when loading an ECP5
- *(fpga)* a BUFMRCE's bits in each row it drives, and a pad road's USED
- *(fpga)* answer the Ledger SE's MCU-flash probes from fabric
- *(fpga)* close the primitive ledger's last classes against Vivado
- *(fpga)* the UltraPlus's other hard IP, warm boot, PLL pad forms, DSP timing
- *(fpga)* every iCE40 die on its real fabric
- *(fpga)* timing analysis and timing-driven place and route for the iCE40UP5K
- *(fpga)* write a DRP block's frames with Vivado's ECC
- *(fpga)* ground a clock manager's open CLKIN2 and clocks as Vivado does
- *(fpga)* tie a BUFGCE's I1 to one as Vivado does
- *(fpga)* drive an IO register's OCLKM from its OCLK's clock
- *(fpga)* set the clock rows' and rebuffers' bits by Vivado's rules
- *(fpga)* the iCE40UP5K's PLL and oscillators, measured against the board's crystal
- *(fpga)* the iCE40UP5K's eight DSP blocks, checked against a model on the board
- *(fpga)* block RAM and single-port RAM on the real iCE40UP5K
- *(fpga)* place, route and write a bitstream on the real iCE40UP5K
- *(fpga)* an iCE40UP5K-SG48 device file
- *(fetch)* Project IceStorm's iCE40 database, from Debian's package
- *(program)* iCE40 SPI configuration and flash over FT2232H MPSSE
- *(fpga)* give a route's late cells other bels of their tiles
- *(cynthion)* a bare smart card on PMOD A, as a USB serial port
- *(fpga)* time a distributed RAM's write address as Vivado does
- *(fpga)* charge the clock's pessimism between regions as Vivado does
- *(fpga)* charge a wire's branches as Vivado's timer does
- *(fpga)* time tables, the clock's margin and a DSP chain as Vivado does
- *(fpga)* time a register by its bel while placing it
- *(fpga)* charge every MUX output's sinks as Vivado does
- *(fpga)* charge a 5FF's MUX output to its launch
- *(fpga)* route for each path group's latest path, met or not
- *(fpga)* write the placement's estimate beside the routed one
- *(xray)* give Vivado a counter's propagate as a way through, no cell
- *(xray)* tie a carry generate to ground on the bypass input, as Vivado does
- *(place)* refuse a finished placement that double-books a slice wire
- *(fpga)* time the 7-series fitted model at the part's speed grade
- *(fpga)* when the clock reaches each register of the XC7A35T, measured
- *(fpga)* give a late lookup table's inputs as Vivado gives them
- *(fpga)* deep memories and single ports as Vivado builds them
- *(verilog)* dynamic arrays and queues
- *(verilog)* recursive subroutines called at run time, inlined to a depth
- *(sim)* force and release a bit- or part-select of a net
- *(verilog)* call a function or task of an instance below
- *(verilog)* %p of packed arrays and arrays of more than one dimension
- *(verilog)* unpacked arrays in subroutines, as slices and as results
- *(verilog)* interfaces and parameters as the instance gives them
- *(verilog)* unpacked structs, each member keeping its type
- *(verilog)* nets, primitives and hierarchy as xsim builds them
- *(verilog)* simulate what xsim simulates, for 118 more of the corpus
- *(sim)* %p prints a value's structure as xsim does
- *(verilog)* $typename
- *(sim)* $countones, $countbits, $onehot, $onehot0 and $isunknown
- *(sim)* $printtimescale prints the scope's time unit and precision
- *(vhdl)* std.textio writes to the standard output
- *(vhdl)* arrays of more than one dimension
- *(vhdl)* bundle ieee.numeric_std_unsigned
- *(vhdl)* aggregates of vectors, a signed 'value, a scalar against a vector
- *(sim)* inertial delay, marked on the IR's delay, for VHDL's `after`
- *(vhdl)* nested assignment targets
- *(vhdl)* read and assign arrays of wide elements whole, and string objects
- *(vhdl)* unconstrained parameters, results and string objects take their bounds
- *(vhdl)* to_string with a unit, digits or format, and minimum of vectors
- *(vhdl)* real objects, and ieee.math_real at run time
- *(vhdl)* VHDL waits, signal history, initial values and std.env
- *(vhdl)* unroll loops whose parameter bounds a slice, and jump out of nested loops
- *(vhdl)* build report messages at run time, as xsim prints them
- *(fpga)* 7-series routes weighed as Vivado's timer finds them
- *(fpga)* byte write enables, arranged as Vivado arranges them
- *(ir)* write part of a memory element
- *(fpga)* both halves' ways through a table by default, measured again
- *(fpga)* when the clock reaches each register, measured and placed by
- *(fpga)* median moves, which bring a stranded cell back
- *(fpga)* a dedicated group's own wires cost nothing in the placement's estimate

### Fixed

- *(ir)* an inout port connected to a concatenation is inlined onto its pieces
- *(tools)* rv32imac's model writes its corpus with LF on every platform
- *(tools)* the rv32imac model gives up at once on a program that will not halt
- *(fpga)* clock an IDDR/ODDR on a single-pad `_SING` IO tile
- *(tools)* the gate packages the crate in a target directory of its own
- *(fpga)* an IO register on a single-pad IO tile is refused before placing
- *(fpga)* an ODDR on a 7-series buffer's enable is refused before placing
- *(fpga)* logic on a 7-series PLL's CLKOUT0 is timed
- *(fpga)* an ODDR on the pad of a 7-series single-pad IO tile routes
- *(ir)* an inout port connected to a slice is inlined onto those bits
- *(ir)* BitView expands each shared expression once
- *(fpga)* a sum of products with a term too small for a block stays driven
- *(ip)* iterate sdram_burst's test ports without a range loop
- *(ip)* iterate h264_inter's test sub-types without a range loop
- *(fpga)* a block RAM port with a clock but nothing else is tied off
- *(fpga)* serve the smartcard-ctl interface string, and reset flash-read counters per LOAD
- *(docs)* escape pipes in three rustdoc markdown tables
- *(fpga)* a block RAM port of width 0 writes nothing
- *(program)* drop LSC_REFRESH from the ECP5 load so Apollo does not re-enumerate
- *(fpga)* a FIFO with EN_SYN false loses REGCE and holds RSTREG idle
- *(cynthion)* the Nano S bench takes no guard time beyond ISO 7816's two etu
- *(fpga)* an iCE40 synchronous reset waits for the enable, so widen it in mapping
- *(fpga)* keep a refined group only if better with its branch's load
- *(fpga)* report a cell put on a held site rather than panic
- *(fpga)* walk a clock buffer's road from its pad in the site's order
- *(xray)* give an exported constant table its pin on A6
- *(xray)* let Vivado tie a carry lane's generate around Reticle's routes
- *(xray)* place a Vivado export's slice readers before what they read
- *(tools)* time a netlist alone with its clocks apart and its periods tight
- *(fpga)* fold a table that reads a flip-flop and its merged copy
- *(xray)* offer the router one input of a signal a table reads twice
- *(sim)* lookup tables resolve an unknown input their function ignores
- *(fpga)* a 7-series build that is not fully routed fails
- *(xray)* read a carry out off the lane above a sum read beside it
- *(sim)* delays, switches and wake order as xsim simulates them
- *(verilog)* unique and priority if warn, and unique0 case does not
- *(verilog)* an immediate assertion runs its pass or its fail action
- *(verilog)* %m names the block, task or function it is written in
- *(sim)* $monitor prints only when a monitored value changes
- *(sim)* $random and $dist_* as IEEE 1364-2005 defines them
- *(verilog)* a module has the `timescale written before it
- *(sim)* format $display values as xsim prints them
- *(vhdl)* `=` of two std_logic values compares them exactly
- *(vhdl)* downward array initial values, aggregate targets, aliases, wide case ranges
- *(vhdl)* literals, std_logic folding, matching and shifts as xsim has them
- *(fpga)* a flip-flop's setup by how its data arrives, measured

### Other

- *(ip)* h264_dec decodes CABAC and the 8x8 transform, and says when it meets weights
- *(h264)* the model's corpus is 61 streams, said once
- *(ip)* h264_dec at 80 macroblock rows and 45 columns, in the 720x1280 layout
- *(h264)* two crafted streams for the decoded picture buffer
- *(snes)* the plan and the contracts for a Super Nintendo compatible console
- *(nes)* the AccuracyCoin harness survives a test that crashes the program
- *(nes)* a harness that runs the AccuracyCoin test ROM on the console
- *(tools)* CABAC streams for cabac_init_idc, slices, width, the 8x8 transform and I_PCM
- *(ip)* rv32imac's header gives the interrupt priority the core has
- *(ip)* rv32imac measured beside rv32i, and what each check of it rests on
- *(ip)* rv32imac under the architecture tests, compiled C and examples/soc
- *(ip)* rv32imac's retirement trace held to an instruction-set model
- *(ip)* High-profile streams h264_recon can take, and their dumps
- *(ip)* vr4300's routed timing, from the run once it had ended
- the plan for a Nintendo 64 compatible console
- *(ip)* vr4300's README, and its place in the library
- *(ip)* vr4300's Count on count_tick, which nothing drove
- *(ip)* armv4t held to a model, to independent vectors and to compiled C
- *(fpga)* measure the OBUFT tristate's ZINV_T1 and DATA_RATE_TQ.BUF
- *(fpga)* sweep input delays on bank 35's two _SING balls
- *(fpga)* a failed build in two load-sensitive tests says how it ended
- *(synth)* enumerate only places that are arithmetic on their indices
- *(fpga)* the deblocker's 205,796 lookup tables, measured again
- *(synth)* a select or part-write at a computed place is a multiplexer
- *(ip)* h264_recon reproduces the model's decode of real streams
- *(ip)* h264_recon's README, and its throughput measured
- *(h264)* state in section 1 the choices the model's dumps made
- *(h264)* move direct_spatial_mv_pred_flag and cabac_init_idc to SLICE_DBLK
- *(h264)* model dumps in the parse agent's token layout, and an I_PCM corpus
- *(h264)* Baseline test streams from libx264 and ffmpeg's decode of each
- *(h264)* the syntax token stream the decoder's stages share
- *(fpga)* regenerate the qor placed-bitstream ledger
- *(fpga)* run four Vivado jobs at a time by default
- *(fpga)* the stray byte seen once more, and the board's flash state
- *(fpga)* the Husky-changing Vivado rules, applied and measured
- *(fpga)* the iCE40UP5K board checks as ignored tests, and the stray 0x00
- *(fpga)* the RGB LED seen stepping from flash on the iCE40UP5K board
- *(fpga)* a tile's bels, measured against Vivado
- *(trellis)* the RAM-and-resets design packs into 76 tiles now
- Nano S SEPROXYHAL card bench (seph_mcu + iso7816_uart + usb_cdc_acm on AUX)
- *(fpga)* satisfy the lints nightly clippy adds
- *(fpga)* measure the placement's share of the distance to Vivado again
- *(fpga)* the placements, side by side
- *(fpga)* the placement's estimate, refitted and not kept
- *(xray)* hold a 7-series build to the same bytes in two processes
- *(fpga)* a way through to the propagate, measured against Vivado
- *(fpga)* pair lookup tables only when a design needs the sites
- *(fpga)* the other clocks whose netlist is over 1.10 of Vivado's
- *(fpga)* copy a flip-flop read by a wide fanout, as Vivado's synthesis does
- *(fpga)* put a sum of three terms on one carry chain, as Vivado does
- *(fpga)* a placement Vivado refused that was legal
- *(fpga)* the netlist against Vivado's, placed by Vivado
- *(fpga)* synthesise equalities, small adders and resets as Vivado does
- *(fpga)* speed grades, measured
- *(fpga)* the same bitstream, sooner — where the time went and what changed
- *(xray)* ask a clock question of each wire name once
- *(synth)* name a scalarised memory's words from one index
- *(synth)* find an aliased net's readers in one walk, not one each
- *(fpga)* name a run of new cells from one index, not a scan each
- *(route)* a radix queue for the expansion, and physical nodes in one pass
- *(place)* cheaper site rules and legality checks, same answers
- *(xray)* parse the tile grid once, and look pip delays up by number
- *(fpga)* the clock's arrival on the XC7A35T, measured
- *(fpga)* sdp_65536x4 in the memory corpus, and legacy builds routed
- *(fpga)* deep memories and single ports as Vivado builds them, measured
- the corpus defects, fixed, and the reading that was wrong
- *(sim)* the RAMB18E1 and DSP48E1 Vivado made of the language corpus
- *(sim)* the language against xsim, and the corpus synthesised by both
- *(sim)* a language corpus held to what xsim printed
- *(sim)* system tasks and functions, measured against xsim
- *(sim)* what still differs from xsim for VHDL, and why
- *(fpga)* the 7-series route costs ask each wire name once
- *(fpga)* byte writes as Vivado arranges them, measured
- *(fpga)* filling slices, measured

## [0.0.8](https://github.com/KarpelesLab/reticle/compare/v0.0.7...v0.0.8) - 2026-11-07

### Added

- *(fpga)* eight flip-flops a slice, through a lookup table as Vivado does
- *(fpga)* arrange inferred memories as Vivado arranges them
- *(fpga)* a carry in that is a signal goes on CYINIT, as Vivado puts it
- *(fpga)* pack a RAM's registers and a delay's serialiser as Vivado does
- *(synth)* blast a case as a tree of multiplexers, behind --synthesis
- *(synth)* read what a register loads as Vivado does, behind --synthesis
- *(fpga)* synthesise for the 7 series as Vivado does, behind --synthesis
- *(synth)* map for depth as Vivado's synthesis reaches it
- *(tools)* count netlists by Vivado's own counting
- *(fpga)* --vivado-placement writes every primitive probe Vivado places
- *(fpga)* the XC7A35T's CPG236 is its package, and the probes have a ledger on it
- *(fpga)* leave the longest chains' lookup tables unpaired, under the fitted model
- *(fpga)* route for time as Vivado's timer counts it, under the fitted model
- *(fpga)* under the fitted delay model, time no pad no constraint names
- *(sim)* IDELAYE2, IDELAYCTRL, one-clock FIFOs and STARTUPE2, held to xsim
- *(sim)* models of the 7-series hard blocks, held to xsim
- *(fpga)* an IDELAYE2's own arc in the 7-series timing
- *(fpga)* an XDC's write_bitstream options reach the bitstream
- *(fpga)* an IDELAYE2 into an ISERDESE2's DDLY, as Vivado builds it
- *(fpga)* a 7-series delay model fitted to Vivado's timer
- *(fpga)* input delays, their controllers and DCIRESET, as Vivado builds them
- *(fpga)* the six DIFF_OUT pad buffers, as Vivado builds them
- *(fpga)* FIFO18E1 and FIFO36E1 by name, as Vivado writes them
- *(xray)* the configuration primitives, as Vivado writes them
- *(fpga)* ISERDESE2 and OSERDESE2, as Vivado 2026.1 writes them
- *(fpga)* RAMB18E1 and RAMB36E1 by name, and inferred, as Vivado writes them
- *(fpga)* every distributed RAM Vivado uses, as Vivado writes it
- *(fpga)* regional clock buffers, and clock managers as Vivado sets them
- *(fpga)* BUFGCTRL by name, and BUFGMUX_CTRL and IBUFGDS, as Vivado wrote them
- *(fpga)* IDDR, IDDR_2CLK and ODDR in every setting, as Vivado wrote them
- *(fpga)* the pad buffers by name, with Vivado's bits, and OBUFT's T honoured
- *(fpga)* every IO standard of a high-range bank, with Vivado's bits and rules
- *(xray)* shift registers, as Vivado infers and writes them
- *(xray)* a latch in a slice, as Vivado writes one
- *(xray)* place, route and configure a DSP48E1, measured against Vivado
- *(fpga)* frame ECC, and write_bitstream's options, held to Vivado's bytes
- *(fpga)* map onto a slice's MUXF7 and MUXF8, as Vivado wrote them
- *(fpga)* Vivado's timer and bitstream on Reticle's implementation
- *(fpga)* read Vivado's XDC, held to what Vivado read
- *(fpga)* --decode, and Vivado's real answers for the primitive probes
- *(fpga)* 7-series cells by name, checked against Vivado's simulator
- *(ip)* ssd1306_dc_decode, the missing D/C tag read from the commands
- *(spi_display_rx)* work with no dc wire, from the place in a run
- *(fpga)* a Cynthion that streams JPEG frames out of its USB port
- *(husky)* the Plus's build script places with seed 4, at 39 of 40 three times
- *(husky)* the Plus's build script places with the seed measured best again
- *(fpga)* the placer keeps each clock region within its twelve lines
- *(husky)* the Plus's build script places with the seed measured best
- *(fpga)* the hold check ends paths at block RAM inputs too
- *(fpga)* --timing-endpoints lists every connection out of an IO tile's register
- *(fpga)* a subtraction of narrower operands is a chain of their width
- *(fpga)* a route that does not converge names the signals on its worst nodes
- *(fpga)* critical connections pull together in the global placement
- *(fpga)* an anneal that has stopped improving stops
- *(uray)* the path report times any finished route
- *(uray)* list the latest paths by the router's model
- *(uray)* a falling-edge flip-flop, run on the ZCU104
- *(fpga)* read several constraint files; the Husky Plus keeps its analyser together
- *(fpga)* a clock constraint may name a net below the top module
- *(fpga)* compare equalities of sixteen bits or more in lanes by default
- *(xray)* pair lookup tables only when they share two inputs or more
- *(fpga)* a route whose clocks leave the network is placed again too
- *(fpga)* a 7-series route that does not converge is placed again
- *(fpga)* a route that gives up says whose its worst nodes are
- *(fpga)* a route that does not converge names what holds its worst wires
- *(fpga)* --place-seed chooses the placer's seed
- *(fpga)* set_max_delay gives paths from or to an instance a delay of their own
- *(xray)* a clock manager's fine phase shift is timed on its clock
- *(fpga)* a subtraction goes onto the 7-series carry chain
- *(xray)* a clock manager's outputs and a clock's own pad are timed
- *(husky)* the deep FIFO stand-ins are banked, at the Plus's depths
- *(fpga)* a critical connection's congestion charge is capped
- *(fpga)* --timing-endpoints lists the wires of the latest paths
- *(fpga)* --routed-netlist writes the design the bitstream is made from
- *(cli)* verify inlines a module with instances
- *(fpga)* --timing-endpoints writes every late endpoint's path
- *(husky)* run NewAE's testbench on Reticle's own mapped netlist
- *(verilog)* hierarchical references and force/release in testbenches
- *(verilog)* simulate reals, and read .v files as SystemVerilog with --sv
- *(place)* time each of an output pad's pins on its own
- *(xray)* report the route's detours and where the late endpoints are
- *(route)* keep a congested signal's clear branches, and clean up the critical ones
- *(place)* report each pad's own latest path, and the flow prints the late ones
- *(xray)* `--timing-driven` routes for time, with the pips' own delays
- *(route)* time each pass with the placer's model, and keep the search cheap
- *(place)* path groups, and the analysis given routed delays
- *(examples)* nes: the console's picture as a JPEG file
- *(place)* global buffers that feed one another sit a cascade apart
- *(place)* an input delay, and registers held where it can be met
- *(xray)* the timing model reads the tables and the constraints
- *(place)* time connections, not boxes, and against the longest path
- *(xray)* `--timing-driven` places a 7-series design for its clocks' periods
- *(place)* a timing-driven placement weights each signal by its criticality
- *(cli)* `--max-pips` raises the 7-series loader's limit
- *(xc7)* the XC7A100T in the FTG256 package, NewAE's Husky Plus
- *(route)* a lookup table's inputs are the router's, a congested box grows, and a clock enters its pin off the network
- *(place)* place a dense design globally, and pack each lookup table with its flip-flops
- *(uray)* --timing prints each routing pass, and 32 neurons route
- *(cli)* `--report` prints the 7-series placement too
- *(route)* each pass reports the signals it rerouted and the nodes it visited
- *(ip)* mjpeg_enc: pixels in, a whole JPEG out
- *(ip)* mjpeg_enc: the entropy coder, checked byte for byte
- *(ip)* mjpeg_enc: quantisation and the zig-zag of Figure A.6
- *(ip)* mjpeg_enc, the forward DCT of T.81, with no multiplier
- *(ip)* adpcm_ima, IMA ADPCM both ways, checked against ffmpeg
- *(ip)* pattern_gen, the pixel source the video outputs had no occupant for
- *(cli)* --timing times the 7-series flow, and each routing pass as it ends
- *(place)* the legaliser joins a slice before it opens one

### Fixed

- *(synth)* a case tree takes constants of its subject's own width
- *(fpga)* --decode reads a DRP block's frame ECC as Vivado writes it
- *(fpga)* both halves of a pair take its IBUFDISABLE and INTERMDISABLE
- *(fpga)* an input delay controller taken away drives its RDY by a lookup table
- *(fpga)* an XADC's CONVST is routed, its INIT_42 defaulted, and IN_USE is two bits
- *(fpga)* a serialiser's other clocks go onto the buffer its CLK takes
- *(verilog)* refuse a variable assignment delay and an array of reals
- *(verilog)* integer operators inside a real expression, and real arguments
- *(verilog)* a select of an array element is that element's bits
- *(verilog)* round a fractional delay to the precision, not the unit
- *(fpga)* leave a shift register's contents out of its frame's ECC, and build FRAME_ECCE2 beside one
- *(verilog)* an edge of a bit-select is an edge of that bit
- *(sim)* a signed memory's element reads as signed
- *(fpga)* close the block RAM ties' wires outright, not by a cost that weighs delay
- *(fpga)* two more borrows clippy 1.99 calls needless
- *(fpga)* two borrows clippy 1.99 calls needless
- *(ssd1306)* the device's boot and its frames, from a capture of it
- *(uray)* flip-flops in the inverted clock region load on the edge written
- *(xray)* a pad in the top tile of an IO column has its features
- *(fpga)* the placer leaves an 18-bit block RAM's neighbour empty
- *(husky)* the analyser's FIFO stand-in times its write side in one period
- *(fpga)* no route passes through a regional clock buffer left unlit
- *(husky)* the second ADC FIFO stage's write address and enable are registered by each segment
- *(fpga)* a block RAM's ports are timed in their own clocks' domains
- *(fpga)* a carry lane's generate read elsewhere keeps its own table
- *(fpga)* a clean-up that does not converge keeps the legal routing
- *(fpga)* a region may name a register below the top without a warning
- *(fpga)* weigh a multicycle path against the latest of its own kind
- *(fpga)* merging constraints keeps the input delays
- *(fpga)* seat a region's cells first only when the usual order fails
- *(fpga)* seat a region's cells before cells free to go anywhere
- *(fpga)* a region assignment below the top is not reported as matching nothing
- *(xray)* a clock through a BUFGMUX is timed at the faster of its two
- *(fpga)* one wire, one driver: a route may not drive a long line twice
- *(xray)* read the ADC: clock IDDRs on the network, set the bank's LVDS bits, ground their reset
- *(uray)* processor pins are placed at the processor's tile again
- *(fpga)* use contains for the clock name below the top
- *(fpga)* a rigid group that fits nowhere names the cells it holds
- *(xray)* a clock row's track between an HCLK pair's halves is the network
- *(xray)* route late paths at criticality exponent 4, not 8
- *(xray)* a carry lane under a read sum is read through its carry
- *(xray)* a clock row's segments cost nothing, so its skew is not invented
- *(fpga)* a wire that is the only way into a sink is left to its signal
- *(xray)* a clock manager's register port is clocked over the global network
- *(husky)* the Plus's FIFO stand-ins hold what NewAE's thresholds need
- *(fpga)* no subtraction goes onto the carry chain by default
- *(fpga)* only a subtraction of sixteen bits or more goes onto the chain
- *(fpga)* the critical congestion cap is lifted when the route stalls
- *(fpga)* the router times a swapped-input sink where it ended
- *(fpga)* a buffered clock reaches its clock pins over the network alone
- *(husky)* register the FIFO stand-in's gray pointers before they cross
- *(fpga)* time a clock manager's register port on its DCLK
- *(fpga)* a flip-flop powers up at the value its register declares
- *(fpga)* write a bidirectional pad's pins as bits of its port
- *(sim)* an inout port joined to part of a net resolves both ways
- *(verilog)* an explicit port, .a(a_pad), binds the net it names
- *(verilog)* real arguments, $realtobits and $realtime, and --top under --param
- *(verilog)* an inout and an assign on one wire are a bus, not two drivers
- *(place)* seat a register held for time farther rather than fail
- *(verilog)* drive an element of a net array from an instance output
- *(synth)* absorb a combinational cycle that is none bit by bit
- *(route)* draw a signal's box two programmable hops from its pins
- *(xray)* charge a fixed buffer's delay to the node it drives
- *(xray)* a global buffer's cascade to its neighbour has a bit of its own
- *(uray)* place and route processor pins where their wires enter the fabric
- *(xray)* a clock pad on the die's left half reaches its buffers by road
- *(xray)* a clock pad reaches its buffer on its own road
- *(constraints)* a timing exception may name what lies below the top
- *(place)* place globally from a fifth full, not a third
- *(primitives)* the limit on a memory built of logic counts what is built
- *(cli)* `--top` finds the module after `--param` specialises it
- *(synth)* a wire array's elements keep the values assigned to them
- *(fpga)* no backend places a hard multiplier, so no bitstream maps one
- *(techcells)* a reset that is one bit of a vector is inverted once

### Other

- *(fpga)* eight flip-flops a slice, measured
- *(fpga)* the ways through a table's periods, by Vivado's timer
- *(fpga)* memories as Vivado arranges them, measured
- *(fpga)* the memory arrangement's periods, by Vivado's timer
- *(fpga)* a corpus of inferred memories, and how Vivado arranges each
- *(fpga)* packing against Vivado's, measured
- *(fpga)* area against Vivado's, measured
- *(fpga)* the area build's figures, by Vivado's counting and its timer
- *(synth)* prove every block's mapping as the 7 series maps it
- *(fpga)* synthesis against Vivado's, measured
- *(fpga)* the primitives on the XC7A35T, and the clock rules both dies settle
- *(fpga)* every probe's pinned tiles are Vivado's, on all three parts
- *(fpga)* placement and routing against Vivado's own flow, measured
- *(fpga)* hold the periods Vivado's timer has each design achieve
- *(fpga)* keep each signal's box, weight and pin count together
- *(fpga)* time each pass's routes without SipHash or a scan per sink
- *(fpga)* seat a cell by searching outwards from where it wants to be
- *(fpga)* the router's search reads less memory, and draws a box once
- *(fpga)* find a tile's bits by an index, and ask a tile's arcs without copying them
- *(fpga)* read the annealer's sites and connections from tables of their own
- *(fpga)* judge an annealing move on the placement it has made
- *(fpga)* Reticle's delay model against Vivado's timer, a connection at a time
- *(uray)* 16-byte accesses arrive as two 8-byte beats, and an image takes 0.54 us
- *(bram)* the Husky Plus routes with the default memories
- *(cli)* the block RAM FIFO's ground fans, under both memory mappings
- *(fpga)* a delay into a serialiser is not done
- *(fpga)* an input delay's raw bits, and what twenty mutations found
- *(uray)* the 32-neuron slave answers every image at 100 MHz
- *(bram)* why the Husky Plus does not route with the default memories
- *(uray)* the wide slave still reads a wrong word with the edge corrected
- *(dsp)* skip the pin-table check when the tile types were never fetched
- *(uray)* the pins-at-entry build of r16 answers every image with the edge corrected
- *(place)* read a long move sorted when asking who holds a site
- *(fpga)* clean-ups that run out, measured and left alone
- *(place)* ask a move's legality after its cost
- *(fpga)* where the Husky Plus's placement goes, and a table that did not help
- *(route)* grow the uncritical cap, and charge a long-overused node in full
- *(fpga)* lifting the uncritical cap gradually, not kept
- *(route)* cap what an uncritical search pays for congestion until the route nears legal
- *(uray)* one clock region of the four runs on the other edge, measured on the ZCU104
- *(fpga)* a cap on the congestion charge for uncritical searches, not kept
- *(fpga)* where the build's time goes, against Vivado, and what did not help
- *(xray)* place at effort 3 unless asked otherwise
- *(place)* the move generator reads a column's rows from a table
- *(place)* a timing round that moves nothing ends the rounds
- *(fpga)* small designs timed by Reticle against Vivado's reports
- *(fpga)* segmenting the Plus's analyser FIFO writes moves the seeds, not the mean
- *(fpga)* the Plus's analyser FIFO banked again costs the ADC its fast captures
- *(fpga)* the Plus's 400 MHz failures repeat per seed; the hybrid router saves nothing now
- *(fpga)* the distributed-RAM die's tile count, measured again at 80
- *(fpga)* the Plus's PLL failures do not follow the capture paths' wiring
- *(fpga)* NewAE's bitstream measured on the same forty tests: 36
- *(fpga)* the banked analyser FIFO measured with the clock-region budget
- *(fpga)* a regional buffer taken for wiring, and a clock region's twelve lines
- *(fpga)* what the analyser's glitch sweeps follow, measured over ten seeds
- *(fpga)* the PLL tests' channel is rearclk read as data, measured on the part
- *(husky)* the analyser's FIFO is checked written slower than it is read
- *(husky)* the stand-in testbench checks the analyser's FIFO too
- *(fpga)* ten seeds at parity, and what the failed builds were not
- *(fpga)* the region experiment's five seeds, measured
- *(fpga)* a block RAM on two clocks, timed on one
- *(fpga)* subtractions on the chain again, and what the part's failures follow
- *(uray)* all four clock enables of a slice, run on the ZCU104
- *(fpga)* critical connections pulled together before the anneal, measured on the part
- *(fpga)* faster routing from the literature, measured on the part and not kept
- *(fpga)* a search's record of a node is one structure, its physical node read once
- *(fpga)* the pointer exception and a wider move window, measured and not kept
- *(fpga)* the analyser's broken writes, and two tries not kept
- *(uray)* the AXI timeout block turns an unanswered read into a bus error
- *(fpga)* the input delays lost, and multicycle paths weighed as slack
- *(xray)* four more tries at the fast domains, none kept
- *(xray)* how often one wire had two drivers, and the gearbox at 250 MHz
- *(husky)* interleave the stand-in FIFOs' banks and read a word every cycle
- *(husky)* bank the crossing FIFO and give its read two cycles
- *(husky)* give the slow FIFOs' read two cycles, and no select to cross the die
- *(fpga)* an equality with constant upper bits on the chain is right
- *(xray)* compares on the carry chain measured four ways, still off
- *(xray)* last_sample on the carry chain is right on the part
- *(xray)* the compare rewrite measured again, and wrong on the part again
- *(husky)* time the ADC's clock, with the SAD engine false-pathed
- *(fpga)* the carry chain's subtraction computes right on the part
- *(xray)* seeds, and four changes the part did not want
- *(fpga)* a critical search past its budget is made again as an uncritical one
- *(xray)* banks, derived clocks, and a subtraction the part disagrees with
- *(fpga)* a subtraction on the chain is right legalised for a slice too
- *(xray)* a critical connection that wound through what was left
- *(husky)* the clock that left the network, and what the part does now
- *(ip)* the footprints after combinational cycles are absorbed
- *(xray)* the Plus's register bus works; a capture does not yet
- *(xray)* the bus lane that read zero, and the buffer the delays left out
- *(xray)* what the Plus said of path groups, and where its bits really go
- *(xray)* routing for time, and why the bus got worse before it got better
- *(xray)* the cascade's own bit, and what NewAE's image sets that no feature names
- *(xray)* buffers that feed buffers, and what the Plus still lacks
- *(xray)* the Husky Plus's bus clock and its inputs, measured on the part
- *(xray)* the ChipWhisperer-Husky routes, and what it took (2026-10-20)
- *(xray)* what a Husky build costs on 2026-10-19
- *(place)* a dedicated connection's sites are an array, not a hash map
- *(xray)* legalising a carry chain asks the view it planned with
- *(xray)* the five-input flip-flops, offered and measured, and why they are not kept
- *(xray)* what the route's late passes do, what was tried, and the flip-flops left on the table
- *(arch)* a tile's wire is its tile's first node plus its offset in its type
- *(sim)* a value of two words or fewer is not on the heap, and is not copied to be read
- the exhaustive carry checks and the IP library's variants run on every core
- *(place)* a kind a third full is spread before it is legalised
- *(xray)* the Husky's lookup tables, the triggers that were constants, and the route now
- *(synth)* a select at an odd stride is a multiplexer, not a shifter
- *(synth)* a counter that restarts at its increment takes a reset for its top bits
- *(synth)* a register written a byte at a time takes an enable per byte
- *(xray)* a carry's flip-flops in its macro, and the lane packing that is not done
- the dev and test profiles optimise at level one
- *(place)* a flip-flop that registers a carry's sum joins the carry's macro
- *(xray)* the Husky's route converges now, too slowly to finish
- *(xray)* the congestion charge grows by VPR's 1.3 a pass
- *(fpga)* the trellis tripwires move with the placer again
- *(place)* a kind that fills most of its sites is spread before it is legalised
- *(place)* the anneal starts as wide as legalisation moved a cell
- *(xray)* a wire costs the router one, not one per tile it crosses
- *(xray)* the Husky's second routing pass is most of an hour, not ten minutes
- *(xray)* the Husky places, and why a build took hours
- *(route)* a free first pass, a box from the second, and a charge of two a tile
- *(fpga)* the trellis tripwires move with the new placer, not the synthesiser
- *(xray)* route at a distance charge of one node a tile, rerouting only the contested
- *(route)* a high-fanout data net's search starts from the tree near it
- Revert "perf(route): a high-fanout sink's search starts from the tree near it"
- *(route)* a high-fanout sink's search starts from the tree near it
- *(place)* a large net is a star, and a move checks the pools it touches

## [0.0.7](https://github.com/KarpelesLab/reticle/compare/v0.0.6...v0.0.7) - 2026-10-16

### Added

- *(place)* a cell that finds no legal site says which rule refused each
- *(xray)* two adders behind a multiplexer share one chain, its generate on O5
- *(synth)* a word's writers as a decision tree, not a priority chain
- *(xray)* two functions in one lookup table, as LUT6_2
- *(examples)* NewAE's ChipWhisperer-Husky gateware, as far as it builds
- *(fpga)* a tri-stated output behind an assignment, read inside
- *(fpga)* an inout port's drivers taken bit by bit
- *(verilog)* a tri-state written as a tree of choices, or on one bit
- *(synth)* an array addressed only by constants is registers
- *(synth)* an aligned part-select write is a comparison per group
- *(synth)* a product with a power of two is wiring
- *(synth)* map only the bits of a net something reads
- *(xray)* block RAM parity bits as data, in 18- and 9-bit modes
- *(fpga)* differential pairs on bits of vector ports
- *(synth)* bits of one register driven by several clocked processes
- *(xray)* the XADC, its pins and the register layout prjxray never fuzzed
- *(xray)* BUFMRCE, BUFR and PULLUP instantiated by name
- *(xray)* PLLE2_ADV and MMCME2_ADV instantiated by name
- *(xray)* IDDR and ODDR beside their pads, instantiated by name
- *(xray)* every pad its own io standard, drive and pull, and LVDS pairs
- *(xray)* BUFGCE, BUFGMUX and IBUFG instantiated by name
- *(xc7)* the XC7A35T in its FTG256 package, NewAE's ChipWhisperer-Husky
- *(verilog)* what NewAE's Husky gateware needs from the frontend
- *(verilog)* --define, --include-dir, and macros that carry across files
- *(route)* a timing-driven router, weighing delay by criticality
- *(seph_mcu)* USB from the console, with the MCU's part done in the engine
- *(uray)* a design can bind the processor's AXI master port
- *(ip)* z80: DD CB and FD CB, and every documented encoding is decoded
- *(ip)* z80: the DD and FD prefixes, so IX and IY address with a displacement
- *(ip)* z80: ED's block instructions, and the whole ED space is decoded
- *(ip)* z80: ED's first quadrant, and the fetch address every shape owes
- *(ip)* a Z80, T-state accurate over the unprefixed and CB opcode spaces
- *(fpga)* route: an option to reroute only the signals in contention
- *(basys3)* push and release each of the device's buttons from the console
- *(ip)* seph_mcu, the MCU's end of Ledger's SEPROXYHAL link, and `W` on the card bench
- *(uray)* `reticle fpga` builds ZCU104 bitstreams from Verilog
- *(uray)* tie the processor's unused inputs, as Vivado does
- *(uray)* write an UltraScale+ bitstream, and run one on the ZCU104
- *(uray)* an UltraScale+ routing fabric that fits Vivado's routing
- *(uray)* read UltraScale+ frames and give every bit to its tile

### Fixed

- *(place)* a wire nothing routes into carries only what its bel drives
- *(xray)* keep the router off the ground fans block RAM zero ties need
- *(xray)* a generate that is its lane's own propagate is a zero
- *(verilog)* an indexed part-select wider than its vector reads x above
- *(synth)* no if-let guard, which the minimum Rust version lacks
- *(fpga)* count a net's readers without walking every path
- *(sim)* say why the compiled form refuses a register shared by processes
- *(synth)* walks over shared expressions mark what they have seen
- *(verilog)* a black box keeps the parameters it was given
- *(synth)* a parallel case's clock enable is a tree, not a chain
- *(seph_mcu)* the status says what a real MCU on battery says
- *(verilog)* an output port's initialiser is its time-zero value
- *(ip)* z80: the three undecoded prefixes trap instead of calling, and every implemented encoding is timed
- *(uray)* give the router 100 passes rather than 40
- *(fpga)* route: judge a signal's contention by its physical nodes
- *(uray)* tie the processor's inputs before the design is routed
- *(uray)* route a large design in minutes rather than not at all
- *(fpga)* the ECP5's narrow block RAM modes are right, and the measurement that said otherwise was confounded
- *(seph_mcu)* a characteristic's handle follows its properties, as the radio's did
- *(fpga)* a block RAM mode no part has confirmed is a last resort, and the ECP5's 4-bit one is wrong
- *(fpga)* a block RAM pin one bit wide reaches the fabric, and a pin nothing drives refuses the build
- *(basys3)* the device's buttons press, and the FPGA runs the secure element to its PIN screen
- *(route)* two signals never share one piece of metal, and the readback that found it
- *(basys3)* queue the console's requests, so none sent without waiting is lost
- *(uray)* stop the region before the first UltraRAM column
- *(fpga)* refuse an instance the place-and-route netlist cannot hold
- *(xray)* keep a global clock on the global network, and refuse when it is not
- *(xray)* a block RAM data bit nothing stores or reads cannot fail a build
- *(fpga)* `--place-*` reaches the placer for 7-series and Gowin bitstreams

### Other

- *(viewer)* the rendered site of the split-register golden
- *(uray)* the AXI slave answers at 100 MHz with its inputs registered
- *(ip)* z80: the opcode table checked against a second reference
- *(ip)* inflate: every ordered pair of the 59 zlib streams decodes
- *(card-bench)* USB over the console, step by step, for the bench
- *(ip)* z80: plain registers instead of an indexed file, 3650 to 2885 LUT4
- *(uray)* a binarized network on the ZCU104, and how fast it answers
- *(cynthion)* a distributed RAM read and written at one address in one cycle, measured on a part
- *(cynthion)* a block RAM read in the cycle its address is written, measured on a part
- *(inflate)* the corpus in corpus order, through one instance, with the deflate cases refused
- *(card-bench)* the initialisation frame itself
- what another machine needs to drive the card bench
- what another machine needs to drive the card bench
- *(uray)* count the processor's clocks on the ZCU104 — PL_CLK0 is 100 MHz
- *(uray)* a flip-flop clocked by hand from Linux behaves as an FDRE
- *(uray)* the ZCU104 takes zero ECC, and how far ZU3EG routing carries
- *(fpga)* the nine placements were one, and what nine really give

## [0.0.6](https://github.com/KarpelesLab/reticle/compare/v0.0.5...v0.0.6) - 2026-10-09

### Added

- *(basys3)* the PPS exchange and 2 Mbaud, on a real card
- *(fpga)* a device file may name the pins whose constant it ties itself
- *(basys3)* an ISO 7816 terminal that talks, and name the tiles a decode cannot check
- *(xray)* drive a pin in a `*_SING` IO tile, and say why when a ball cannot be
- *(ip)* an ISO 7816-3 character layer, so a card can be talked to
- *(fpga)* put the ECP5's carry chain on the fabric, and place it
- *(fpga)* a third carry shape, and the ECP5's CCU2C is it
- *(xray)* place, route and configure a RAMB18E1 with its contents
- *(examples)* a Basys 3 counter written as count + 1
- *(xray)* legalise a mapped CARRY4 chain for a 7-series slice
- *(xray)* give a slice's CARRY4 its pins, its muxes and its constants
- *(place)* read dedicated wiring off the graph and keep it rigid
- *(fpga)* a config entry for a pin tied to a constant
- *(xray)* place, route and configure a PLLE2_BASE on the 7-series fabric
- *(fpga)* let a design read its generated clock's LOCKED, and place a PLL
- *(xray)* place a RAM64X1D on a SLICEM's D and C lookup tables
- *(xc7)* map a multiply onto DSP48E1
- *(fpga)* let a `dsp` line tie pins, set parameters and multiply signed
- *(fpga)* say when a design outgrows its part number, not its die
- *(xray)* switch on a pad's weak pull-up when the constraints ask
- *(fpga)* an output a tri-state drives becomes the family's OBUFT
- *(xray)* route a 7-series tristate through the OLOGIC to the pad's T
- *(spi_display_rx)* state the rate as a ratio of clocks, not a frequency
- *(ip)* receive a display's four-wire SPI by oversampling it
- *(ip)* uart 1.1.0, because the character format is new ports
- *(uart)* let the host choose the framing, and say which error it was
- *(ip)* an inflate block, and the compcol corpus it will be checked against

### Fixed

- *(xray)* gate the clock-buffer test on the features its helper needs
- *(xray)* a `BUFGCTRL` is not a wire, and a clock walked through one for free
- *(xray)* `WEBWE[7:4]` is not used in TDP, so it may not fail a build
- *(docs)* the library footprints, three rows this round moved and two it did not
- *(fpga)* a constant on a block RAM's address or a pad's data, two faces
- *(basys3)* a monitor on the contact, and untrack six build artefacts
- *(docs)* retract "bad balls" — the count moves with the route, not the pin
- *(docs)* five footprint rows the table had not been regenerated for
- *(fpga)* a PLL has run on a part, and its own two tiles do not decode
- *(ip)* spi_display_rx counted a frame its chip select never closed
- *(xray)* a tileconn join must land on the tile type the file names
- *(docs)* retract two board findings; the fault is the clock
- *(tests)* an import the gate's per-feature clippy loop refuses
- *(fpga)* a constant on a carry cell's operand needs a driver, not a tie
- *(tests)* a cast nightly clippy refuses and stable does not yet
- *(xray)* refuse a DSP48E1 by name, and keep multiplies in LUTs for --bitstream
- *(program)* hand the FTDI channel back to the serial driver on macOS
- *(test)* two branches, two meanings of `Frame`, one file
- *(uart)* eight modules in four files, because a file list is an interface too

### Other

- *(ip)* the glitch filter costs one flip-flop, even switched off
- *(xray)* the A/B pair, and what ruled the pad out
- *(fpga)* the nine placements, measured rather than asserted
- *(xray)* simulate a wide status word's mapped netlist, and verify the 7-series routing
- *(fpga)* count the exemption rows correctly
- *(xray)* the address remedy is the idle policy, not a driver
- *(fpga)* say which remedy each of the two pins got
- *(fpga)* what two databases and three bitstreams settled about constants
- *(fpga)* no primitive input is left holding a constant, for every role
- *(xray)* a `*_SING` IO tile drives a pin on silicon
- *(xray)* an ISO 7816 card brought up on a Basys 3, and it answers
- *(xray)* six Pmod balls lose their decode when used bidirectionally
- *(xray)* the serial port works, and four subsystems check out on the part
- *(xray)* the carry chain is right, on an instrument checked first
- *(fpga)* the four designs counted, and which nets the welded joins hit
- *(xray)* most IO pads do not follow their logic on a Basys 3
- *(xray)* a carry chain on a Basys 3, and it computes the wrong number
- *(fpga)* the move-window experiment was run, and it is not the fix
- *(fpga)* the placer this fabric's chain actually goes through, re-measured
- *(place)* one dedicated-wiring mechanism, measured on two families
- *(ip)* re-measure the twelve rows the merge left stale
- *(fpga)* the gap this round leaves open is routing, and it is measurable
- *(fpga)* break a paragraph that two edits ran together
- *(fpga)* 57 tiles, because the pointers gained a share of two constants
- *(fpga)* what the crypto console measures now, and that routing got slower
- *(fpga)* two LUT4 counts the constant drivers moved
- *(fpga)* two board tests pass with carry chains in them
- *(ip)* put the iCE40 paragraph after the two it was interrupting
- *(fpga)* the iCE40 place, route and bits goldens the two constant LUTs move
- *(fpga)* the structural check the board had to stand in for
- *(fpga)* forty-four rows, not thirty-nine
- *(fpga)* place the carry chain twice and insist it lands the same
- *(ip)* inflate's Adler-32 is the smallest measurement of the gap
- *(fpga)* read a carry cell's truth tables back out of the image
- *(fpga)* the CCU2C, the direction of its chain, and the bit it shares
- *(fpga)* read 2131 CCU2C out of the vendor's bitstreams, and route one
- *(ip)* re-measure every ECP5 row, now that an adder is a carry chain
- *(fpga)* show a solver the inside of a CCU2C
- *(fpga)* the exploratory test that reads a CCU2C out of a vendor bitstream
- *(xray)* what block RAM rests on, checked and quoted
- *(xray)* the PLL, what is computed, what is quoted, and the reset trap
- *(xray)* a distributed RAM on a SLICEM, checked and quoted
- *(xray)* a distributed RAM to a decoded .bit, and a board demo for it
- *(xray)* what a 7-series tristate costs, and which parts are quoted
- *(xray)* a bidirectional Pmod pin and an OBUFT, decoded to the routing
- *(spi_display_rx)* hold every output to the registers-only walk
- *(ip)* what a block written from nobody's specification looks like
- *(uart)* put the UART's two handshakes under the in_ready rule
- *(uart)* what the board said, which is that five codings are five waveforms
- *(ip-library)* introduce the UART's page, and what a loopback cannot see
- *(uart)* the catalogue, the footprints and the block README
- *(ip)* check that a stream's `in_ready` really is a function of registers
- *(ip)* what inflate's tests do, and that compression is the half still missing
- *(ip)* the compress category, and what inflate measured
- *(ip)* measure inflate against compcol, and fix the byte a stalled copy dropped

## [0.0.5](https://github.com/KarpelesLab/reticle/compare/v0.0.4...v0.0.5) - 2026-10-07

### Added

- *(fpga)* build the console with either crypto core, because both do not route
- *(fpga)* both crypto blocks behind a Cynthion's USB serial port
- *(ip)* a crypto category, with SHA-256 and ChaCha20
- *(cli)* walk the IP library for `reticle build`, and --locked
- *(ip)* resolve a dependency by name against an IP library
- *(ip)* two pulses that say what the proxy forwarded, and the board's self-powered bit
- *(ip)* a USB transaction proxy behind the hub, with pass-through addressing
- *(trellis)* a DP16KD can be placed, and its bits are in three tiles
- *(place)* give the annealer VPR's adaptive schedule and a range limit
- *(hub)* a single-port USB 2.0 hub the kernel's own hub driver binds
- *(fpga)* `--place-effort`, and the measurement that says not to lower it
- *(fpga)* a design on the TARGET port's balls places, routes and decodes
- *(fpga)* the left and bottom edges of an ECP5 are described
- *(ip)* a USB full-speed host behind a ULPI transceiver
- *(fpga)* a distributed RAM spends its tile's LSR1, and the placer knows
- *(monitor)* the whole machine answers through the board's transceiver
- *(examples)* a 6502 monitor with its console on a USB serial port
- *(uart)* the host's baud rate reaches the divisor
- *(usb)* the endpoint buffers are arrays, and the byte multiplexer is gone

### Fixed

- *(fpga)* either terminator ends a line, and a digit counter that saturates
- *(place)* a clock buffer may only take a site its driver can reach
- *(tests)* give the example tests the library index their manifests need
- *(ip)* a SETUP that preempts a transaction the engine is still running
- *(tests)* three lints nightly clippy reports that stable does not yet
- *(trellis)* a memory's clock keeps the threshold, and an idle port needs one tie
- *(place)* keep the public docs out of the private items
- *(place)* one helper for the range limit's conversion to tiles
- *(sim)* a lookup table is unknown only when an unknown input can change it
- *(hub)* the hardware test raced the kernel's own hub driver
- *(hub)* the board console's character counter was a bit too wide
- *(fpga)* a public doc comment linked a private function
- *(fpga)* the TARGET host's report printed every label beside another item's value
- two lints a newer clippy reports and this machine's does not
- *(ip)* four defects the host found, and the model defect that hid two
- *(monitor)* the ACIA's clock-source bits belong to the host, not the 6502
- *(monitor)* the ACIA's clock source is one field, not half of one
- *(tests)* the lints the gate insists on, and a correct file count

### Other

- *(crypto)* what the board said, which is no
- *(crypto)* ask the part whether one line gets one answer, before asking whether it is right
- *(fpga)* what LED 5 actually says, which is two signals behaving differently
- *(crypto)* check the big keystream digests, and put the key back first
- *(crypto)* the console in simulation through the whole USB stack, and on a part
- *(ip)* re-measure the library index now that it holds thirty-one
- *(ip)* what each crypto block defends against, and what it does not
- keep the two-line `Pins:` / `Sources:` headers two lines
- *(ip)* what the move measured, and the lock file it writes
- rewrap the paragraphs the longer IP paths overflowed
- *(ip)* follow the packages into their categories
- *(ip)* pin the `library` grammar, and say why P0101 was looking there
- *(ip)* the library root, the index's measured cost, and the three failures
- *(fpga)* which eleven signals the proxy board design does not route
- the proxy measured on a part, and the CDC port re-verified after GET_STATUS
- *(ip)* the proxy's page, the library's, and the hub's reset and GET_STATUS
- *(fpga)* the block RAM's image is fifteen bits smaller on the new annealer
- *(trellis)* a block RAM's pins come out of the database, and the refusal is not shown failing
- *(trellis)* what ecppack writes for a block RAM, and a design that uses two
- *(place)* say what the start-temperature probe samples now
- *(place)* say which per-move numbers were counted and which were read
- *(place)* the lutram case, and the arc count that was really 693
- *(trellis)* pin the new placements, and stop pinning a placer's choice
- *(place)* say where the 73-tile window comes from
- *(place)* the account of the annealing schedule, measured
- *(sim)* what `x` costs, cell by cell, and where it is still invented
- one more section number that should be a named port state
- *(hub)* cite only the subsections whose numbering has been checked
- *(hub)* the board design's console names the fields its header claims
- *(hub)* the hub in the footprint table, the equivalence proof and the
- *(hub)* ten simulation tests of the hub, through both link layers
- *(fpga)* the routing goldens gain the line that counts the search
- *(fpga)* what an ECP5 build costs, and a guard that counts rather than times
- *(fpga)* two inner loops that did thirty-two times the work asked of them
- *(fpga)* the placer rescanned a thousand-sink net on every move
- *(fpga)* the ECP5 flow's fixed cost, and the placer's legality check
- *(synth)* the performance figures are the final ones, measured twice
- *(synth)* the profile after the work, beside the profile before it
- *(synth)* where synthesis spends its time, and two guards that count work
- *(synth)* the cofactor built a truth table to read one word out of it
- *(synth)* the cone walks allocated and hashed once per cut, and twice per proof
- *(synth)* the mapper spent half its time hashing four-byte keys
- *(tests)* two lints on the report test's byte capture
- the left edge of this die is on a part, and a transceiver's vendor ID is the witness
- *(trellis)* the section that quoted the error now quotes the bitstream
- *(fpga)* two doc comments that still counted two edges
- *(trellis)* all four edges of the pad model, and what a board cannot show here
- *(fpga)* what Lattice's own packer writes for a left- and a bottom-edge pad
- a green gate here is not a green CI, and the toolchain is why
- *(ip)* the device's answer delay is one number now, and the model is why
- *(ip)* a descriptor in packets of eight, and the bytes against a third implementation
- *(fpga)* two edges of the die, and the day the other two stopped being theoretical
- *(tests)* rustfmt the transceiver model's new guard
- *(ip)* the host's page, and what writing a second thing against one bus found
- *(monitor)* the rejection path and the editing keys, against the original
- the three examples pin uart's fourth source
- the example that ends on a part, in the roadmap
- *(monitor)* which of the ACIA's facts were read and which were inferred
- *(monitor)* the terminal session, and the one measurement nobody took
- *(monitor)* the ROM costs one lookup table a byte, measured
- the file every agent in this project has been told to read
- *(fpga)* the probe reaches eight lookup tables, not sixty-four
- *(usb)* quote the flow's own reason for the iCE40 fallback
- *(usb)* the shift-register shape moves bytes too
- *(usb)* the array's footprint, and the permutation that was never tested

## [0.0.4](https://github.com/KarpelesLab/reticle/compare/v0.0.3...v0.0.4) - 2026-09-28

### Added

- *(usb)* carry 64 bytes a packet and send SERIAL_STATE
- *(fpga)* model an ECP5 slice's distributed-RAM mode, so a design with one places
- *(synth)* prove a mapped netlist equivalent to what it was mapped from
- *(fpga)* a serial port on the Cynthion, bridged to a UART and looped back
- *(ir)* every vendor spelling of keep, and a keep that is off
- *(verilog)* the black-box warning says there is no search path
- *(asic)* the same check, with the liberty library as what is supplied
- *(fpga)* refuse a design with a hole in it before mapping any of it
- *(ir)* name the module an instance cannot find, and the instance
- *(fpga)* a constant zero is on a part now, in a byte a host reads back
- *(fpga)* the Cynthion's AUX port loops endpoint 1 back, and a host drives it
- *(ip)* endpoints beside endpoint 0, and descriptors the class writes
- *(fpga)* a flip-flop whose data is a constant gets a lookup table to take it from

### Fixed

- *(usb)* send SERIAL_STATE when the host opens the port, not once per configuration
- *(ip)* read the descriptor blob with one part-select again
- *(synth)* compose a merged cut's function instead of re-simulating its cone
- *(fpga)* the echo register is taken before it is refilled, not after
- *(test)* the reattach is not a collapsible if
- *(test)* factor the mapping test's cases into a struct, and the roadmap
- *(ip)* the descriptor ROM is read a page at a time, because LUT4 got it wrong
- *(synth)* the keep predicate is public, and the sim census knows keep_reg
- *(synth)* a keep on a register keeps the register
- *(ir)* the note describes a declared black box, it does not promise one
- *(sim)* a module nothing declares cannot be simulated
- *(ip)* the PLL wrapper passes on the whole block, not most of it

### Other

- *(usb)* say what was measured, not a model of it
- *(usb)* the notification test's list has five items, not four
- the placement gap these two documents call permanent is closed
- *(usb)* the throughput figures are in section 5, not section 6
- *(usb)* the last two places that said an open waits for a carrier
- *(roadmap)* correct the carrier claim and the distributed-RAM one
- *(usb)* give the throughput's spread, not only its median
- *(usb)* pin the boundary of the over-long packet check
- *(usb)* send SERIAL_STATE through the ULPI transceiver too
- *(ip)* one round-trip figure disagreed with the prose beside it
- *(fpga)* the constant-zero probe reaches eight lookup tables, not sixty-four
- *(usb)* the terminal wait is five seconds, not one
- *(usb)* the manifest and the block table say the notification endpoint sends
- *(usb)* the test file's header explains the transceiver model's correction
- *(ip)* the library page's CHECKED list and test summary name the notification
- *(usb)* re-quote section 5 off the part, with the notification in it
- *(usb)* name the distributed RAM as the shape to try next
- *(ip)* refresh the footprint table after the bus-reset guard
- *(usb)* cite sections of PSTN 1.2 rather than table numbers not checked
- *(usb)* the roadmap and the READMEs say 64 bytes and a notification
- *(usb)* what the packet size costs and what it bought
- *(usb)* hold the board's designs and tests to 64-byte packets
- *(usb)* measure the loopback's throughput on the part
- *(fpga)* pin the distributed RAM's wire table and its address permutation
- *(fpga)* write down everything ecppack writes for a distributed RAM
- *(roadmap)* record mapped-netlist verification under phase 5
- the flow's own output is not a file to commit
- *(ip)* mark the driver's reasons as readings, and re-measure the bitstream
- *(ip)* three measurements of the FIFO refusal, not five
- *(ip)* say which ECP5 the FIFO was refused on, and which is inferred
- *(ip)* eight-byte packets cost transactions, not the number that was quoted
- *(cli)* read the line coding back off the part, and mark the claims honestly
- *(ip)* the serial port, its provenance, and what a host said
- *(cli)* the kernel's own driver binds it, and bytes go round through a UART
- *(ip)* the serial port enumerated, its requests answered, its bytes moved
- *(viewer)* the site for the new synthesis golden
- *(synth)* name the two places a keep is still dropped in silence
- *(synth)* the backend packers are not as careful as the optimiser
- *(synth)* say exactly which rewrites a kept object still gets
- what keep promises, and what still applies to a kept object
- *(synth)* keep from both front ends, through the whole pipeline
- *(ip)* the silent black box that cost a bogus FAIL is a diagnostic now
- where the line between a black box and a missing module falls
- *(cli)* the Cynthion build without its IP sources names the module
- *(fpga)* say that the control bitstream was a scratch copy and was put back
- *(fpga)* the probe's header names the test that exists, and the right cost
- *(fpga)* the unused reset wire is a different shape, and it is measured
- *(fpga)* a constant one is on a part now, and a constant zero is not
- the footprints both of this week's changes add up to
- what the endpoints are, what is derived, and what has run on a part
- *(ip)* a byte index is a shift, and this compiler does not know that yet
- *(ip)* bytes through endpoint 1, through both link layers and both ways
- the constant is built now, and the vendor's own bitstreams said how
- *(fpga)* every flip-flop of Lattice's own bitstreams has a driver, and four are constants

## [0.0.3](https://github.com/KarpelesLab/reticle/compare/v0.0.2...v0.0.3) - 2026-09-27

### Added

- *(fpga)* the console and the ULPI trace that found the fault
- *(fpga)* the edge rate every ULPI pin of this board asks for
- *(fpga)* a Cynthion told that its own board crosses DP and DM
- *(fpga)* a design that puts a Cynthion's transceiver back to sleep
- *(fpga)* a USB device on a Cynthion's AUX port, built and loaded
- *(fpga)* an eight-bit bidirectional bus on a Cynthion's right edge
- *(fpga)* a field is read back as the value that leaves fewest bits unexplained
- *(fpga)* the bidirectional pads of a Lattice ECP5
- *(verilog)* a conditional assignment to high impedance is a tri-state driver
- *(fpga)* an inout port with a tri-state driver becomes a bidirectional pad
- *(ip)* a USB device over ULPI, for a board whose lines the FPGA cannot drive
- *(fpga)* the global clock network of the Lattice ECP5
- *(fpga)* a base cost per node, so a wire class can be preferred
- *(fpga)* interconnect for the Lattice ECP5, and a routed design on a board
- *(program)* configure a Lattice ECP5's SRAM over a Cynthion's Apollo
- *(fpga)* a Lattice ECP5 fabric from Project Trellis, and its pads
- *(vhdl)* evaluate at elaboration what a width can be made of
- *(program)* read an ECP5 through a Cynthion's Apollo debugger
- *(fpga)* per-bank IO standards for Gowin, and a four-button test
- *(fpga)* write and load a Gowin GW2A bitstream, and run one on a board
- *(cli)* fetch the chip databases into ~/.cache/reticle
- *(fpga)* describe the GW2A-18 of a Sipeed Tang Primer 20K
- *(fpga)* read Project Apicula's Gowin chip database as an Arch
- *(ir)* let a `FileProvider` hand over bytes as well as text
- *(fpga)* the Gowin `.fs` bitstream container
- *(msgpack)* a hand-written MessagePack reader
- *(fpga)* route a clocked design across a real 7-series clock tree
- *(fpga)* map a clocked design onto real 7-series sites
- *(fpga)* give a real 7-series bel its pins, and route the milestone
- *(cli)* `reticle program <file.bit>` loads a bitstream into a board
- *(program)* configure a 7-series FPGA over JTAG, sans-I/O
- *(fpga)* emit a 7-series bitstream from `reticle fpga`
- *(fpga)* read a real 7-series fabric and write a real .bit
- *(examples)* give the NES a Basys 3 target through vga_out
- *(cli)* override a parameter or generic from the command line
- *(fpga)* map 7-series adders onto CARRY4
- *(examples)* give the Apple II a Basys 3 target through vga_out
- *(examples)* add an NES-compatible console built from the IP library
- *(examples)* add an Apple II-compatible computer with DVI video
- *(test)* give the 6502 assembler the `<` and `>` byte operators
- *(fpga)* take a 7-series design to the files Vivado reads
- *(fpga)* describe the Xilinx 7-series and the XC7A35T

### Fixed

- *(fpga)* a slew rate a tile type does not declare is not a missing pad
- *(ip)* four states in two bits, and a host reads the descriptor
- *(fpga)* a register bit nothing drives is refused, not brought up as a one
- *(ip)* a turnaround a host would wait for, not only one ULPI asks for
- *(ip)* three things a transceiver's datasheet says that ULPI does not
- *(ip)* a pair whose pull-up is still charging is not a bus reset
- *(program)* a bitstream's compression dictionary is not a header command
- *(fpga)* two cells that share a bel pin must agree about what is on it
- *(ir)* report a reversed slice instead of panicking
- *(vhdl)* lower a clocked conditional assignment, and name the latch
- *(vhdl)* six defects semantic analysis showed on real VHDL
- *(vhdl)* parse the attributes and ranges the grammar spells oddly
- *(cli)* list every adapter, not only the FTDI ones
- *(program)* report a missing Cynthion as one, not as a missing cable
- *(fpga)* give each bit of a bus constrained bit by bit its own pin
- *(program)* account for every bit of the status word, reserved included
- *(program)* stop shifting Xilinx instructions at a part that is not one
- *(fpga)* record the GW2A-18's speed grade as the string it is
- *(program)* read the adapter's chip and the part's IDCODE without guessing
- *(test)* link the C example against macOS's USB framework
- *(fpga)* use a frame address the tiny test part really has
- *(test)* brace the names the NES's Vivado script asserts
- *(test)* name the one-bit waveform the video decoder takes
- *(test)* keep the carry tests compiling without the formal feature
- *(verilog)* accept a string literal where a vector is wanted
- *(test)* compare the lowering tripwire against itself, not a clock
- *(fpga)* stop unique_name rescanning the module per candidate
- *(synth)* collect dead expressions before renumbering memories
- *(fpga)* stop two false constraint reports on a hierarchical design

### Other

- one flip-flop fewer, because a state register is two bits wide
- *(ip)* a transceiver that reports LineState late, which this one does
- *(ip)* the falling turnaround is the link's, so the model demands it
- the board crosses D+ and D-, and the host now calls it full speed
- *(fpga)* the Cynthion top level's transceiver starts its pair at SE0
- the transceiver and the host name opposite wires
- a transceiver's registers outlive the FPGA's configuration
- correct three measurements, and say where the variants went
- an eight-bit bidirectional bus, and a host that saw a device attach
- the bidirectional pad reads back what it drives
- a bidirectional pad has been loaded into the Cynthion's ECP5
- *(test)* the USB host model drives a pair, not a device's pins
- the Cynthion's clocked design blinks
- a clocked design has been loaded into the Cynthion's ECP5
- a routed design works on the Cynthion's ECP5
- *(fpga)* the Cynthion does not number its LEDs, so say which end to read
- *(fpga)* stop allocating a wire's name for every pip of a graph
- the Cynthion's LEDs are lit
- *(vhdl)* measure the front end against CERN's Colibri library
- *(program)* drop a redundant explicit intra-doc link target
- *(apollo)* say how many times the read was performed, and from where
- *(roadmap)* record the Apollo transport and the ECP5 it identified
- *(apollo)* record what the board confirmed and what it contradicted
- *(apollo)* specify the Cynthion debugger's USB protocol
- *(fpga)* say that the Basys 3 blink design was watched blinking
- *(fpga)* drop a block left over from collapsing an if in the loader
- *(fpga)* say that `--probe` is not safe to point at a Gowin part
- what the Gowin flow reads, and what it has never done
- what the clocked design established on a real part, and what it did not
- say that one design from this flow has run on a part
- *(fpga)* intern a pip's configuration bits so a real die fits
- *(program)* what loading a bitstream into a real board established
- *(fpga)* say what the real 7-series flow establishes and what it does not
- *(json)* share the JSON parser between the LSP and the FPGA side
- *(examples)* document the NES's Basys 3 target and its colour depth
- *(fpga)* say what the carry report counts on a wide element
- *(fpga)* record the 7-series carry chain and what it saves
- *(examples)* count the fourth package and the fourth source
- *(examples)* map the Apple II onto the Basys 3's Artix-7
- *(ip)* hold vga_out to the raster, the blanking and the polarity
- tidy the example list after merging two branches into it
- *(nes)* check the $2007 data port and what $2000 does to `t`
- record examples/apple2 in the README and the roadmap
- tidy the two lines the 7-series note added
- *(fpga)* map a small memory onto the 7-series distributed RAM
- describe the Xilinx 7-series backend and what it does not prove
- *(fpga)* take three designs onto the Artix-7 end to end

## [0.0.2](https://github.com/KarpelesLab/reticle/compare/v0.0.1...v0.0.2) - 2026-09-22

### Added

- *(examples)* add a MOS 6502 computer built from the IP library
- *(ip)* add a MOS 6502 core to the library

### Fixed

- *(test)* stop the language server goldens depending on the version
- *(test)* stop the FST goldens depending on the crate version

### Other

- add a guide to packaging a CPU as Reticle IP
- *(test)* share the 8N1 waveform decoder between the examples
- *(verilog)* pin the formatter moving a parameter's comment

## [0.0.1](https://github.com/KarpelesLab/reticle/compare/v0.0.0...v0.0.1) - 2026-09-22

### Added

- *(formal)* decide combinational miters by SAT sweeping
- *(cli)* give every synthesising command a file provider
- *(fpga)* describe block RAM layouts and partial pin lists in the device database
- *(ip)* add usb_device_fs, a full-speed USB device that enumerates
- *(ip)* add eth_mac_rgmii on eth_mac_rmii's frame logic
- *(ip)* add dvi_tx, DVI output serialised through DDR registers
- *(ip)* add hyperram_ctrl, a HyperBus controller through the DDR IO path
- *(ip)* add sdram_ctrl, an SDR SDRAM controller held to the datasheet
- *(cli)* add lsp, search, add, asic and an interactive sim
- *(fpga)* configure double-data-rate IO registers and IO delays
- *(fpga)* instantiate a PLL for a clock the board does not have
- *(fpga)* duplicate a block RAM for a register file's read ports
- *(fpga)* build a memory that misses a block RAM out of logic
- *(fpga)* invert a reset the family has no polarity for
- *(synth)* add arithmetic lowering with a choice of architectures
- *(viewer)* render a design as schematic and reference HTML pages
- *(cli)* add `reticle cache` over a directory-backed store
- *(cache)* add a content-addressed cache of elaborated modules
- *(ip)* add rv32i, eth_mac_rmii and spiflash_xip to the library
- *(sim)* add a compiled two-state cycle-based fast mode
- *(ip)* add a static registry index and the library half of `reticle add`
- *(ip)* import IP-XACT component descriptions
- *(asic)* map designs onto a Liberty library and hand off to OpenROAD
- *(ffi)* add a C API and a WebAssembly surface for embedding
- *(synth)* report estimated combinational depth
- *(fpga)* add placement, routing and bitstream generation
- *(lsp)* add a language server for Verilog and VHDL
- *(cli)* check assertions and write coverage from sim
- *(sim)* add an interactive session with breakpoints on net changes
- *(sim)* add line and toggle coverage with a text and LCOV report
- *(sim)* add concurrent assertions with an SVA and PSL subset
- *(ip)* add the Reticle IP library blocks under ip/
- *(vhdl)* bundle the remaining ieee libraries with native builtin bodies
- *(cli)* add the build command for IP projects
- *(ip)* lower VHDL sources in a project build
- *(ip)* add IP and project manifests with dependency resolution
- *(cli)* add the timing command
- *(timing)* add clock domain crossing analysis
- *(timing)* add static timing analysis
- *(vhdl)* add elaboration and lowering to the IR
- *(cli)* add the fpga command and a synth equivalence flag
- *(fpga)* map to device primitives and complete the nextpnr flow
- *(synth)* add post-synthesis equivalence checking
- *(synth)* add the cellify pass
- *(cli)* expose technology mapping from synth
- *(fpga)* add device database, primitive mapping and constraints
- *(synth)* add AIG optimiser and LUT/gate technology mapping
- *(cli)* take Verilog sources for every stage, add fmt
- *(verilog)* add elaboration and lowering to the IR
- *(vhdl)* add semantic analysis and the std/ieee libraries
- *(vhdl)* add the source formatter
- *(verilog)* add the source formatter
- *(fmt)* add a Wadler document printer and a line diff
- *(cli)* write FST waveforms from sim
- *(sim)* add FST waveform writer with in-crate LZ4 and zlib
- *(ir)* add flattening, uniquification and hierarchy queries
- *(verilog)* add AST-level linter with 28 rules
- *(asic)* add Liberty, LEF and DEF readers and writers
- *(cli)* wire check, synth, emit, sim and verify subcommands
- *(synth)* add process lowering, FF/latch/memory/FSM inference and opt passes
- *(ir)* add Verilog, VHDL, JSON, BLIF and EDIF emitters
- *(formal)* add bit-blaster, BMC, k-induction, equivalence checking and reachability lint
- *(sim)* add event-driven simulator, VCD writer and cosim API
- *(verilog)* add parser and AST
- *(vhdl)* add the VHDL-2008 parser and AST
- *(formal)* add CDCL SAT solver and Tseitin encoder
- *(ir)* add the unified design IR with text format
- *(verilog)* add preprocessor and lexer
- add string interner and 4-state Logic value type
- *(vhdl)* add the VHDL-2008 lexer

### Fixed

- *(cache)* record the files synthesis reads and re-check them on every hit
- *(verilog,sim,synth)* load memory files, run bare system tasks, print memory words
- *(fpga)* flatten the design in synthesize_for
- *(fpga)* give block RAM its initial contents and duplicate read-only memories
- *(cli)* let sim read $readmemh files from disk
- *(ip,fpga)* keep a project's top, and give a zero-step delay nothing
- *(asic)* round the area in the flow report
- *(test)* skip the C link test on the MSVC target
- *(synth)* let the gate mapper invert a gate's output
- *(viewer)* keep a bus width when its wire label has to be cut
- *(viewer)* cut a wire label to the room before the next box
- *(synth,fpga)* two defects writing the RISC-V core exposed
- *(sim)* close eight divergences a code review found in compiled mode
- *(sim)* apply chained asynchronous resets in dependency order
- *(sim)* give every compiled operation kind its own cache key
- *(ip)* word the inferred bus prefix note for the case with no prefix
- *(sim)* compute the gzip trailer length in 64-bit arithmetic
- *(timing)* recognise a synchroniser written as a shifting register
- *(timing)* say when a netlist's storage is hidden in black boxes
- *(synth)* keep an asynchronous reset asynchronous after a VHDL frontend
- *(vhdl)* analyse component instantiations and defaulted generics
- make the cli feature build and pin golden line endings
- *(test)* skip environment-dependent tests instead of failing
- *(test)* drop a duplicated feature guard in the lint test

### Other

- *(synth)* share the FRAIG simulation classes and sweep loop
- *(soc)* assert the four FPGA backend fixes, and update the docs
- *(ip)* prove phase 8 on a RISC-V SoC built from the IP library
- *(test)* move the RV32I assembler into a shared test module
- mark the device-primitive IP blocks done in the roadmap
- *(fpga)* pin a zero-step IO delay still building a delay element
- mark arithmetic lowering done in the roadmap
- *(synth)* prove and measure the arithmetic architectures
- *(cache)* write up the incremental build, measurements included
- *(cache)* cover the invalidation directions and a damaged store
- record the larger IP blocks in the roadmap and changelog
- *(sim)* re-measure compiled fast mode after the correctness fixes
- *(sim)* report the compiled fast mode measurement properly
- *(ip)* document the registry index and the IP-XACT import
- note the ASIC standard-cell flow in the README
- *(asic)* document the ASIC flow and tick phase 6
- note the C API, WebAssembly build and language server
- *(ffi)* pass --lib in the documented cargo rustc commands
- *(fpga)* document the routing architecture and tick phase 6
- *(sim)* add a simulation guide covering the whole stage
- *(ip)* point at the IP library and tick phase 8's library item
- *(ip)* co-simulate and measure every IP library block
- note the bundled ieee packages in the README
- *(vhdl)* record where the numeric lowering departs from the packages
- *(ip)* drop the unused requirement table from the lock builder
- *(ip)* document the manifest formats and tick phase 8
- *(ip)* add golden project builds and example IP packages
- *(timing)* document the timing model and what it leaves out
- *(timing)* add golden timing and crossing reports
- describe the source formatters
- *(sim)* mention FST capture and guard its test by feature
- *(ir)* point walk's module docs at the new hier module
- guard integration tests by feature and widen the matrix
- *(ir)* use logic::Logic as the IR constant type

### Added

- IP library: three larger blocks under `ip/`, taking it to fourteen.
  `rv32i` is the whole RV32I base integer instruction set in a
  multi-cycle machine-mode core with traps, interrupts and the machine
  CSRs, tested by assembling RISC-V machine code and running it — every
  instruction class, an array summed in a loop, and Fibonacci computed
  recursively on a stack. `eth_mac_rmii` is an Ethernet MAC over RMII,
  which is single data rate and so needs no device primitive the FPGA
  backend lacks, tested by looping its transmitter into its receiver and
  by rejecting a frame with a flipped dibit. `spiflash_xip` is a
  read-only execute-in-place path from a serial NOR flash, presenting
  the same memory port `rv32i` puts on its instruction side. Each has a
  manifest, a co-simulation test and a measured footprint in
  `docs/ip-library.md`.
- Incremental compilation behind the new `cache` feature: a
  content-addressed store of elaborated and synthesised modules, keyed on
  the source text that produced them, the options, the parameter set, the
  compiler version, the feature set and the keys of their dependencies.
  Editing a leaf invalidates it and everything above it; editing a
  top-level file invalidates only that module. Artefacts are the IR's
  `.rtl` text, so an entry is inspectable by hand. `Storage` is a
  four-method trait — the library ships the in-memory backend and the
  `reticle cache` command supplies a directory-backed one — with eviction
  by total size in least-recently-used order and a `verify` that catches a
  store damaged behind the build's back. See `docs/cache.md`, which
  includes the cases where the cache does not help.

- VHDL: the remaining bundled standard libraries — `ieee.numeric_std`,
  `ieee.numeric_bit`, `ieee.math_real`, `ieee.std_logic_textio` and the
  Synopsys `std_logic_arith`, `std_logic_unsigned` and `std_logic_signed`.
  Each ships its declarations as VHDL and marks every subprogram
  `attribute foreign`; the bodies are native Rust over `logic::Logic`,
  shared between the analyser's constant folding and the elaborator's
  lowering to IR operators. A design using `unsigned` or `signed`
  arithmetic now analyses, elaborates and simulates.

### Fixed

- Verilog `$readmemh`, `$readmemb`, `$writememh` and `$writememb`, with
  their optional start and end addresses. The IR has a statement for
  them, `StmtKind::MemFile`, that names the memory itself; the Verilog
  frontend used to pass the memory as a string, which the simulator
  refused, so no `$readmemh` written in Verilog loaded anything. The
  simulator now loads through its `FileProvider` and hands saved files
  back through `Simulator::written_files`; synthesis reads an
  `initial` block's `$readmemh` through the same trait, given in the new
  `SynthOptions::files`, into the memory's initial contents, and says
  which file it could not load (`S0018`) instead of dropping the call.
  The trait and `MemoryFiles` moved to `ir::memfile` and are still
  re-exported from `sim`.
- Verilog: a system task written without parentheses (`$finish;`,
  `$stop;`, `$display;`) is the same call as its parenthesised form; it
  used to be dropped without a word.
- Verilog: a memory element in a `$display`-family argument
  (`$display("%h", mem[1])`) prints the word, not the memory's name.
