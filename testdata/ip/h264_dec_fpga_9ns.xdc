# The four pins of testdata/ip/h264_dec_fpga.v on the XC7A100T-FGG484, in
# bank 34: the clock on its MRCC ball R4, at the decoder's 100 MHz.
# PLACEHOLDERS, as every pin of this decoder is until there is a board.
set_property -dict {PACKAGE_PIN R4 IOSTANDARD LVCMOS33} [get_ports clk]
set_property -dict {PACKAGE_PIN T1 IOSTANDARD LVCMOS33} [get_ports rst_n]
set_property -dict {PACKAGE_PIN U2 IOSTANDARD LVCMOS33} [get_ports sin]
set_property -dict {PACKAGE_PIN U3 IOSTANDARD LVCMOS33} [get_ports sout]
# Asked for 9.000 ns, not the decoder's 10: the flow stops improving a
# placement once it meets its period, so a block is asked for less to see
# where it stops. Otherwise testdata/ip/h264_dec_fpga.xdc.
create_clock -period 9.000 -name clk [get_ports clk]
