# The four pins of testdata/ip/audio_out_timing.v on the XC7A100T-FGG484:
# bank 34, the clock on R4. PLACEHOLDERS for a timing estimate, not a board.
set_property -dict {PACKAGE_PIN R4 IOSTANDARD LVCMOS33} [get_ports clk]
set_property -dict {PACKAGE_PIN T1 IOSTANDARD LVCMOS33} [get_ports rst_n]
set_property -dict {PACKAGE_PIN U2 IOSTANDARD LVCMOS33} [get_ports din]
set_property -dict {PACKAGE_PIN U3 IOSTANDARD LVCMOS33} [get_ports dout]
create_clock -period 10.000 -name clk [get_ports clk]
