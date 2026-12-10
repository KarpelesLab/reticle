# The four pins of mpeg2_dec_harness.v on the XC7A100T-FGG484: bank 34,
# the clock on a clock-capable pin, four of the seven `gpu2d`'s timing
# harness uses (ip/video/gpu2d/fpga/harness_fgg484.xdc).
# PLACEHOLDERS for a timing estimate, not a board: no board is implied and
# nothing built from this was loaded into one. `clk` at 100 MHz, the
# clock `gpu2d` runs its decoders at.
set_property -dict {PACKAGE_PIN R4 IOSTANDARD LVCMOS33} [get_ports clk]
set_property -dict {PACKAGE_PIN T1 IOSTANDARD LVCMOS33} [get_ports rst_n]
set_property -dict {PACKAGE_PIN U2 IOSTANDARD LVCMOS33} [get_ports din]
set_property -dict {PACKAGE_PIN U3 IOSTANDARD LVCMOS33} [get_ports dout]
create_clock -period 10.000 -name clk [get_ports clk]
