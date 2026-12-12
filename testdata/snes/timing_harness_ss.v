// timing_harness_ss — `timing_harness` with the console's save-state port
// built (`SS_ENABLE = 1`), for a routed timing estimate of that console.
//
// Everything `timing_harness.v` says of itself holds here: the console's
// inputs come from a shift register and its outputs go into registers
// folded onto one pin, the ROM is outside, and work RAM and battery RAM
// are the same quarter and sixteenth. What is added is the port: `pause`,
// `ss_we` and every stream's address, strobe and data from the same
// shift register (one set of bits serves several streams, as one serves
// `save_addr` and `cart_rom_mask` in the other harness), `ss_i` from a
// shift register of its own, and `ss_o` and what the streams read into
// registers that are folded in two steps, so that the fold is not what
// is timed. Use the same constraints files.
//
// It computes nothing useful and is not a test of the console.
module timing_harness_ss (
    input  wire clk,
    input  wire sh,
    input  wire si,
    output reg  so
);
    reg  [73:0]   in_r;
    reg  [118:0]  out_r;
    reg  [165:0]  port_r;     // the port's controls and the streams' inputs
    reg  [4691:0] vec_r;      // `ss_i`
    reg  [5048:0] seen_r;     // `ss_o` and what the streams read
    reg  [78:0]   fold_r;

    wire        mclk_en, vid_valid, vid_hsync, vid_vsync, vid_hblank,
                vid_vblank, vid_frame, audio_valid, rom_rd, rom_late,
                uart_tx, dbg_cycle, dbg_sync, dbg_dma, dbg_refresh,
                dbg_stopped, rom_quiet, save_dirty, ss_busy;
    wire [7:0]  save_dout;
    wire [8:0]  vid_x, vid_y;
    wire [14:0] vid_rgb;
    wire [15:0] audio_l, audio_r;
    wire [21:0] rom_addr;

    wire [4691:0] ss_o;
    wire [95:0]   ss_ch_rdata;
    wire [7:0]    ss_wram_rdata, ss_aram_rdata, ss_dsp_reg_dout;
    wire [15:0]   ss_vram_rdata, ss_oam_rdata;
    wire [14:0]   ss_cgram_rdata;
    wire [8:0]    ss_objbuf_rdata;
    wire [6:0]    ss_objlist_rdata;
    wire [142:0]  ss_dsp_vst_dout;
    wire [29:0]   ss_dsp_fir_dout;

    snes_console #(
        .ROM_INTERNAL (0),
        .WRAM_BYTES   (32768),
        .SRAM_BYTES   (2048),
        .ACLK_INC     (412317),
        .SS_ENABLE    (1)
    ) u_console (
        .clk(clk), .rst_n(in_r[0]), .hold(in_r[1]), .mclk_en(mclk_en),
        .joy1(in_r[13:2]), .joy2(in_r[25:14]),
        .cart_hirom(in_r[26]), .cart_rom_mask(in_r[48:27]),
        .cart_ram_en(in_r[49]), .cart_ram_mask(in_r[64:50]),
        .rom_addr(rom_addr), .rom_rd(rom_rd), .rom_data(in_r[72:65]),
        .rom_ready(in_r[73]), .rom_late(rom_late), .rom_quiet(rom_quiet),
        .save_addr(in_r[41:27]), .save_we(in_r[2]), .save_din(in_r[72:65]),
        .save_dout(save_dout), .save_dirty(save_dirty),
        .vid_valid(vid_valid), .vid_x(vid_x), .vid_y(vid_y), .vid_rgb(vid_rgb),
        .vid_hsync(vid_hsync), .vid_vsync(vid_vsync),
        .vid_hblank(vid_hblank), .vid_vblank(vid_vblank), .vid_frame(vid_frame),
        .audio_valid(audio_valid), .audio_l(audio_l), .audio_r(audio_r),
        .uart_tx(uart_tx),
        .dbg_cycle(dbg_cycle), .dbg_sync(dbg_sync), .dbg_dma(dbg_dma),
        .dbg_refresh(dbg_refresh), .dbg_stopped(dbg_stopped),
        .pause(port_r[0]), .ss_o(ss_o), .ss_i(vec_r), .ss_we(port_r[1]),
        .ss_busy(ss_busy),
        .ss_ch_addr(port_r[4:2]), .ss_ch_we(port_r[5]),
        .ss_ch_wdata(port_r[165:70]), .ss_ch_rdata(ss_ch_rdata),
        .ss_wram_addr(port_r[22:6]), .ss_wram_re(port_r[23]),
        .ss_wram_we(port_r[24]), .ss_wram_wdata(port_r[32:25]),
        .ss_wram_rdata(ss_wram_rdata),
        .ss_aram_addr(port_r[48:33]), .ss_aram_re(port_r[49]),
        .ss_aram_we(port_r[50]), .ss_aram_wdata(port_r[58:51]),
        .ss_aram_rdata(ss_aram_rdata),
        .ss_vram_addr(port_r[20:6]), .ss_vram_we(port_r[59]),
        .ss_vram_wdata(port_r[48:33]), .ss_vram_rdata(ss_vram_rdata),
        .ss_cgram_addr(port_r[13:6]), .ss_cgram_we(port_r[60]),
        .ss_cgram_wdata(port_r[47:33]), .ss_cgram_rdata(ss_cgram_rdata),
        .ss_oam_addr(port_r[14:6]), .ss_oam_we(port_r[61]),
        .ss_oam_wdata(port_r[48:33]), .ss_oam_rdata(ss_oam_rdata),
        .ss_objbuf_addr(port_r[13:6]), .ss_objbuf_we(port_r[62]),
        .ss_objbuf_wdata(port_r[41:33]), .ss_objbuf_rdata(ss_objbuf_rdata),
        .ss_objlist_addr(port_r[10:6]), .ss_objlist_we(port_r[63]),
        .ss_objlist_wdata(port_r[39:33]), .ss_objlist_rdata(ss_objlist_rdata),
        .ss_dsp_reg_addr(port_r[12:6]), .ss_dsp_reg_we(port_r[64]),
        .ss_dsp_reg_din(port_r[40:33]), .ss_dsp_reg_dout(ss_dsp_reg_dout),
        .ss_dsp_vst_addr(port_r[8:6]), .ss_dsp_vst_we(port_r[65]),
        .ss_dsp_vst_din({port_r[165:70], port_r[52:6]}),
        .ss_dsp_vst_dout(ss_dsp_vst_dout),
        .ss_dsp_fir_addr(port_r[8:6]), .ss_dsp_fir_we(port_r[66]),
        .ss_dsp_fir_din(port_r[99:70]), .ss_dsp_fir_dout(ss_dsp_fir_dout)
    );

    integer k;
    always @(posedge clk) begin
        if (sh) begin
            in_r   <= {in_r[72:0], si};
            port_r <= {port_r[164:0], in_r[73]};
            vec_r  <= {vec_r[4690:0], port_r[165]};
        end
        out_r <= {rom_addr, vid_rgb, vid_x, vid_y, audio_l, audio_r,
                  mclk_en, vid_valid, vid_hsync, vid_vsync, vid_hblank,
                  vid_vblank, vid_frame, audio_valid, rom_rd, rom_late,
                  uart_tx, dbg_cycle, dbg_sync, dbg_dma, dbg_refresh,
                  dbg_stopped, rom_quiet, save_dirty, save_dout, ss_busy, 5'd0};
        seen_r <= {ss_o, ss_ch_rdata, ss_wram_rdata, ss_aram_rdata,
                   ss_vram_rdata, ss_cgram_rdata, ss_oam_rdata,
                   ss_objbuf_rdata, ss_objlist_rdata, ss_dsp_reg_dout,
                   ss_dsp_vst_dout, ss_dsp_fir_dout, 1'b0};
        for (k = 0; k < 78; k = k + 1)
            fold_r[k] <= ^seen_r[k * 64 +: 64];
        fold_r[78] <= ^seen_r[5048:4992];
        so <= (^out_r) ^ (^fold_r);
    end
endmodule
