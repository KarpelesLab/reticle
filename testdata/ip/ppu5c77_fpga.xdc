# The four pins of testdata/ip/ppu5c77_fpga.v on the XC7A100T-FGG484, in
# bank 34: the clock on its MRCC ball R4, at the console's planned system
# clock of four times the master clock, 85.909 MHz (docs/snes.md §4).
# PLACEHOLDERS, as every pin of this console is until there is a board.
set_property -dict {PACKAGE_PIN R4 IOSTANDARD LVCMOS33} [get_ports clk]
set_property -dict {PACKAGE_PIN T1 IOSTANDARD LVCMOS33} [get_ports rst_n]
set_property -dict {PACKAGE_PIN U2 IOSTANDARD LVCMOS33} [get_ports sin]
set_property -dict {PACKAGE_PIN U3 IOSTANDARD LVCMOS33} [get_ports sout]
create_clock -period 11.640 -name clk [get_ports clk]
