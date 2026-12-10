# The seven pins of gpu2d_harness.v on the XC7A100T-FGG484: bank 34, the
# two clocks on clock-capable pins, the same seven `frame_scanout`'s
# timing harness uses (testdata/ip/frame_scanout_timing.xdc).
# PLACEHOLDERS for a timing estimate, not a board: no board is implied and
# nothing built from this was loaded into one. `clk` at 100 MHz, `pix_clk`
# at the panel's assumed 62.4 MHz (README.md, "Parameters").
set_property -dict {PACKAGE_PIN R4 IOSTANDARD LVCMOS33} [get_ports clk]
set_property -dict {PACKAGE_PIN V4 IOSTANDARD LVCMOS33} [get_ports pix_clk]
set_property -dict {PACKAGE_PIN T1 IOSTANDARD LVCMOS33} [get_ports rst_n]
set_property -dict {PACKAGE_PIN U2 IOSTANDARD LVCMOS33} [get_ports din]
set_property -dict {PACKAGE_PIN U1 IOSTANDARD LVCMOS33} [get_ports pix_din]
set_property -dict {PACKAGE_PIN U3 IOSTANDARD LVCMOS33} [get_ports dout]
set_property -dict {PACKAGE_PIN W1 IOSTANDARD LVCMOS33} [get_ports pix_dout]
create_clock -period 10.000 -name clk [get_ports clk]
create_clock -period 16.026 -name pix_clk [get_ports pix_clk]
