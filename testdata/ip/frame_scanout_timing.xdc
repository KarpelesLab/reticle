# The seven pins of testdata/ip/frame_scanout_timing.v on the
# XC7A100T-FGG484: bank 34, the two clocks on clock-capable pins.
# PLACEHOLDERS for a timing estimate, not a board. 100 MHz and 74.25 MHz.
set_property -dict {PACKAGE_PIN R4 IOSTANDARD LVCMOS33} [get_ports clk]
set_property -dict {PACKAGE_PIN V4 IOSTANDARD LVCMOS33} [get_ports pix_clk]
set_property -dict {PACKAGE_PIN T1 IOSTANDARD LVCMOS33} [get_ports rst_n]
set_property -dict {PACKAGE_PIN U2 IOSTANDARD LVCMOS33} [get_ports din]
set_property -dict {PACKAGE_PIN U1 IOSTANDARD LVCMOS33} [get_ports pix_din]
set_property -dict {PACKAGE_PIN U3 IOSTANDARD LVCMOS33} [get_ports dout]
set_property -dict {PACKAGE_PIN W1 IOSTANDARD LVCMOS33} [get_ports pix_dout]
create_clock -period 10.000 -name clk [get_ports clk]
create_clock -period 13.468 -name pix_clk [get_ports pix_clk]
