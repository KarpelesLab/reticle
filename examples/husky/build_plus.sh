#!/bin/sh
# Builds NewAE's ChipWhisperer-Husky Plus gateware with Reticle: the same
# checkout as build.sh, built as `fpga/vivado/cwhusky_plus.xpr` builds it.
#
#   examples/husky/build_plus.sh <chipwhisperer-husky-fpga checkout> <output dir>
#
# What differs from build.sh, all from cwhusky_plus.xpr's `sources_1`
# fileset: the part is an XC7A100T (`xc7a100tftg256-3`); the defines are
# PLUS, INTERVAL_MATCHING=1 and ESAD, without BB_LIMIT; and the file list
# adds `semipro_slow_fifo.v` and `sad_x4_slowclock.v` and drops `sad_x2.v`
# and `sad_single_counter.v`, in the xpr's order. The pins are husky.rcf's:
# `cwhusky_100.xdc`, the Plus's constraints, places every port on the
# ball `cwhusky.xdc` does (checked by diffing the two), and differs only in
# declaring the ADC clocks at 250 MHz rather than 200, which are on
# internal nets and not in husky.rcf. `husky_plus.rcf` adds what only the
# Plus's build needs, in this part's grid coordinates. The region is the
# XC7A100T's whole grid, 147 by 208 tiles, which declares 77 million pips,
# past what the loader's default limit was when this was written, 48
# million; hence `--max-pips`. The default is 200 million since 2026-12-02
# and the option changes nothing now; it stays because the builds measured
# on the board were made by this line.
#
# `--timing` prints how long each stage took and every routing pass as it
# finishes: the build takes most of an hour, and without it the log says
# nothing about where.
#
# `--timing-driven` is what makes the USB register interface work: placed
# for wirelength alone the bitstream configured and answered on the bus,
# but read back nearly every bit as zero, and NewAE's constraints give
# that read path 15 ns (`set_max_delay 15` in cwhusky_100.xdc). Weighted
# by estimated criticality in `clk_usb`'s domain, it reads back what it
# was written. See README.md.
#
# `--place-seed 4` because the flow is deterministic and that build is
# the one measured best: on the part it passed 39 of NewAE's 40 tests in
# each of three runs, failing only `test_fpga_version`, which compares the
# build time (2026-11-01; NewAE's own bitstream passes 36). Seeds 1 to 5
# passed 37, 39, 34, 39 and 35 (docs/fpga-xray.md). Built through this
# script it was that bitstream byte for byte, in 43 minutes beside other
# work, until 2026-11-18: see below. Seed 3 was chosen before, at 38, 38
# and 39, while the analyser FIFO stand-in's flags missed timing; with
# them fixed it passes 34.
# A change to the sources or to the flow makes a different build of any
# seed, and the choice has to be measured again.
# `--wide-muxes off` because a build of this design that uses `MUXF7` and
# `MUXF8` has not been on a board: docs/fpga-vivado-parity.md says what it
# saves, and the choice has to be measured there before it is made here.
#
# `--srl-min 0` keeps the flip-flops of a chain flip-flops and the copies of one
# copies, as they were when every number here was measured. Without it the design
# has shift registers as Vivado's has, about which nothing has been measured on a
# part; see docs/fpga-vivado-parity.md. Taking it away is a new build to measure.
# `--memories legacy` for the same reason: the default maps memories as
# Vivado does, which changes this design's netlist and placement, and that
# build has not been on a board either (docs/fpga-vivado-parity.md).
# `--delay-model legacy` for the same reason again: the default model is
# fitted to Vivado's timer, and a timing-driven build steers by it, so it
# places and routes this design differently. Every build of it measured on
# a board was made with the legacy model, and this one is that build byte for
# byte; see docs/fpga-vivado-parity.md.
# Since 2026-11-18 neither script writes the bitstream that was on a board:
# the user decided that day that parity with Vivado 2026 comes before a
# byte-identical build, and the 7-series rules Vivado was seen to follow and
# that had been left out for the Husky's sake are applied (the clock rows'
# and rebuffers' bits, an ODDR's OCLKM, a clock manager's CLKIN2 and clock
# ties, the XADC's frame ECC; docs/fpga-vivado-parity.md, "The
# Husky-changing rules, applied"). The flags below still keep everything
# else as it was measured.
# `--synthesis legacy` for the same reason once more: the default synthesises
# as Vivado does, subtractions, orderings and equalities on the carry chain and
# the logic mapped for depth, which is a different netlist, and none of it has
# been on a board. Subtractions on the chain are the one change of this kind
# that has been, and the Husky Plus's captures went wrong with them for a reason
# not found (`MapOptions::min_subtract_carry_width`); see
# docs/fpga-vivado-parity.md, "Synthesis against Vivado's".
# `--route-throughs off` for the same reason too: by default a flip-flop may
# take its data through a lookup table nothing else needs, as Vivado's do, so
# a slice holds eight rather than four, which packs and routes this design
# differently, and that has not been on a board; see docs/fpga-vivado-parity.md,
# "Eight flip-flops a slice".
set -eu

husky=${1:?usage: build.sh <chipwhisperer-husky-fpga checkout> <output dir>}
out=${2:?usage: build.sh <chipwhisperer-husky-fpga checkout> <output dir>}
here=$(cd "$(dirname "$0")" && pwd)
fpga=$husky/fpga
reticle=${RETICLE:-reticle}

mkdir -p "$out"
exec "$reticle" fpga \
    --wide-muxes off --memories legacy --delay-model legacy --synthesis legacy \
    --srl-min 0 --route-throughs off \
    --device xc7a100t-ftg256 \
    --top cwhusky_top \
    --define PLUS --define INTERVAL_MATCHING=1 --define ESAD \
    --include-dir "$fpga/tracewhisperer/hdl" --include-dir "$fpga/hdl" \
    --constraints "$here/husky.rcf" --constraints "$here/husky_plus.rcf" \
    --output-dir "$out" \
    --bitstream "$out/cwhusky_plus_top.bit" \
    --region 0,0,147,208 --max-pips 80000000 --timing-driven --timing \
    --place-seed 4 \
    "$fpga/hdl/includes.v" "$fpga/hdl/setup.v" "$fpga/hdl/registers.v" \
    "$fpga/hdl/clock_managment_advanced.v" "$fpga/hdl/fifo_top_husky.v" \
    "$fpga/hdl/openadc_interface.v" "$fpga/hdl/reg_chipwhisperer.v" \
    "$fpga/hdl/reg_clockglitch.v" "$fpga/hdl/reg_openadc.v" \
    "$fpga/hdl/reg_openadc_adcfifo.v" "$fpga/hdl/trigger_resync.v" \
    "$fpga/hdl/trigger_unit.v" "$fpga/hdl/usb_reg_main.v" "$fpga/hdl/cwhusky_top.v" \
    "$fpga/hdl/reg_husky_adc.v" "$fpga/hdl/reg_mmcm_drp.v" "$fpga/hdl/xadc.v" \
    "$fpga/hdl/slow_debug.v" "$fpga/hdl/clockglitch_a7.v" \
    "$fpga/hdl/mmcm_phaseshift_interface.v" "$fpga/hdl/reg_la.v" "$fpga/hdl/userio.v" \
    "$fpga/tracewhisperer/hdl/trace_top.v" "$fpga/tracewhisperer/hdl/reg_trace.v" \
    "$fpga/tracewhisperer/hdl/fe_capture_trace.v" \
    "$fpga/tracewhisperer/phywhisperer-common/hardware/hdl/fifo.v" \
    "$fpga/tracewhisperer/phywhisperer-common/hardware/hdl/fe_capture_main.v" \
    "$fpga/tracewhisperer/phywhisperer-common/hardware/hdl/reg_main.v" \
    "$fpga/tracewhisperer/hdl/simple_trigger.v" "$fpga/hdl/sad.v" \
    "$fpga/hdl/edge_trigger.v" "$fpga/hdl/trigger_pulse_cdc.v" \
    "$fpga/fpga-common/hdl/cdc_simple.v" "$fpga/fpga-common/hdl/fifo_async.v" \
    "$fpga/fpga-common/hdl/cdc_pulse.v" "$fpga/fpga-common/hdl/fifo_sync.v" \
    "$fpga/fpga-common/hdl/cdc_bus.v" "$fpga/hdl/sad_x2_slowclock.v" \
    "$fpga/hdl/semipro_slow_fifo.v" \
    "$fpga/hdl/trigger_chooser.v" "$fpga/hdl/trigger_sequencer.v" "$fpga/hdl/sad_x4_slowclock.v" \
    "$fpga/hdl/esad.v" "$fpga/hdl/sad_group_trigger.v" \
    "$fpga/fpga-common/hdl/uart_rx.v" "$fpga/hdl/hw_bb_trig.v" \
    "$fpga/hdl/slow_fifo_wrapper.v" "$fpga/hdl/fast_fifo_wrapper.v" \
    "$fpga/fpga-common/hdl/async_resetFFstyle2.v" \
    "$fpga/hdl/trigger_cdc.v" \
    "$here/fifo_generator.v" "$here/xadc_wiz_0.v" "$here/usr_accesse2.v"
