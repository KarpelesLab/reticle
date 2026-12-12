// sdram_dw_bridge_fpga — `sdram_burst_fpga` with `sdram_dw_bridge` on
// port 0, for measuring the bridge with `reticle fpga`.
//
// The same design as testdata/ip/sdram_burst_fpga.v, with the same ports,
// so testdata/ip/sdram_burst_fpga.xdc places it: a PLL, the controller on
// its 7-series pins, pseudo-random clients on ports 1 to 3, and on port 0
// the bridge, whose doubleword master is pseudo-random too. The master
// holds its request until `m_ready`, as the port's shape requires, and
// takes a new one from a 32-bit LFSR when it has none; its read data is
// folded into one bit. None of this is a test of anything (the
// simulation in tests/ip_sdram_burst.rs is): it makes every input of the
// bridge depend on a register and every output reach a pin, so that
// synthesis keeps the whole bridge and the timing report is the bridge's
// and the controller's.
//
// Parameters: NS, the bridge's groups; CLK_DIV, the controller's clock
// as the PLL's VCO (1000 MHz) over CLK_DIV, so 6 is 166.67 MHz (6 ns)
// and 10 is 100 MHz (10 ns). The IDELAYCTRL's 200 MHz stays on CLKOUT2.
module sdram_dw_bridge_fpga #(
    parameter NS      = 8,
    parameter AHEAD   = 2,
    parameter CLK_DIV = 6
) (
    input  wire        clk_in,
    input  wire        rst_n,
    output wire [3:0]  led,
    output wire        sdram_clk,
    output wire        sdram_cke,
    output wire        sdram_cs_n,
    output wire        sdram_ras_n,
    output wire        sdram_cas_n,
    output wire        sdram_we_n,
    output wire [1:0]  sdram_ba,
    output wire [12:0] sdram_a,
    output wire [1:0]  sdram_dqm,
    inout  wire [15:0] sdram_dq
);
    wire fb, cmem, c200, locked, clk, clk_ref;
    PLLE2_BASE #(
        .CLKIN1_PERIOD(20.0), .DIVCLK_DIVIDE(1), .CLKFBOUT_MULT(20),
        .CLKOUT1_DIVIDE(CLK_DIV), .CLKOUT2_DIVIDE(5)
    ) pll (
        .CLKIN1(clk_in), .CLKFBIN(fb), .CLKFBOUT(fb), .CLKOUT1(cmem),
        .CLKOUT2(c200), .LOCKED(locked), .RST(1'b0), .PWRDWN(1'b0)
    );
    BUFG g0 (.I(cmem), .O(clk));
    BUFG g1 (.I(c200), .O(clk_ref));

    // Reset: held until the PLL locks, released synchronously.
    reg [1:0] rs;
    always @(posedge clk or negedge locked)
        if (!locked) rs <= 2'b00;
        else rs <= {rs[0], rst_n};
    wire srst_n = rs[1];

    localparam N = 4;
    reg  [31:0]      lfsr [0:N-1];
    reg  [N-1:0]     fold;
    wire [N-1:0]     cmd_valid, cmd_ready, cmd_we, wr_valid, wr_ready;
    wire [N-1:0]     rd_valid, rd_last;
    wire [N*24-1:0]  cmd_addr;
    wire [N*4-1:0]   cmd_len;
    wire [N*16-1:0]  wr_data, rd_data;
    wire [N*2-1:0]   wr_be;
    genvar p;
    generate
        for (p = 1; p < N; p = p + 1) begin : client
            wire [31:0] r = lfsr[p];
            assign cmd_valid[p] = r[0];
            assign cmd_we[p]    = r[1] & (p != 3);
            assign cmd_len[p*4 +: 4] = r[5:2];
            // Stay inside a row: start no later than column 496.
            assign cmd_addr[p*24 +: 24] = {r[28:13], r[12], r[11:5], 1'b0} & 24'hFFFDFF;
            assign wr_valid[p] = r[6] | r[7];
            assign wr_data[p*16 +: 16] = r[31:16];
            assign wr_be[p*2 +: 2] = 2'b11;
        end
        for (p = 0; p < N; p = p + 1) begin : step
            always @(posedge clk or negedge srst_n)
                if (!srst_n) begin
                    lfsr[p] <= 32'h1 + p;
                    fold[p] <= 1'b0;
                end else begin
                    lfsr[p] <= {lfsr[p][30:0], lfsr[p][31] ^ lfsr[p][21] ^ lfsr[p][1] ^ lfsr[p][0]};
                    if (rd_valid[p]) fold[p] <= fold[p] ^ (^rd_data[p*16 +: 16]) ^ rd_last[p];
                end
        end
    endgenerate

    // Port 0: the bridge, and its master.
    reg         m_req, m_we;
    reg  [24:3] m_addr;
    reg  [63:0] m_wdata;
    reg  [7:0]  m_be;
    wire        m_ready;
    wire [63:0] m_rdata;
    reg         m_fold;
    wire [31:0] mr = lfsr[0];
    always @(posedge clk or negedge srst_n)
        if (!srst_n) begin
            m_req   <= 1'b0;
            m_we    <= 1'b0;
            m_addr  <= 22'd0;
            m_wdata <= 64'd0;
            m_be    <= 8'd0;
            m_fold  <= 1'b0;
        end else begin
            if (!m_req || m_ready) begin
                m_req   <= mr[0] | mr[2];
                m_we    <= mr[1] & mr[3];
                m_addr  <= {mr[31:12], mr[5:4]};
                m_wdata <= {mr, ~mr[15:0], mr[31:16]};
                m_be    <= mr[11:4];
            end
            if (m_ready) m_fold <= m_fold ^ (^m_rdata);
        end
    sdram_dw_bridge #(.NS(NS), .AHEAD(AHEAD)) br (
        .clk(clk), .rst_n(srst_n),
        .m_req(m_req), .m_we(m_we), .m_addr(m_addr), .m_wdata(m_wdata), .m_be(m_be),
        .m_ready(m_ready), .m_rdata(m_rdata),
        .cmd_valid(cmd_valid[0]), .cmd_ready(cmd_ready[0]), .cmd_we(cmd_we[0]),
        .cmd_addr(cmd_addr[23:0]), .cmd_len(cmd_len[3:0]),
        .wr_valid(wr_valid[0]), .wr_ready(wr_ready[0]), .wr_data(wr_data[15:0]),
        .wr_be(wr_be[1:0]), .rd_valid(rd_valid[0]), .rd_data(rd_data[15:0])
    );

    wire init_done, cal_ok, cal_busy, dly_rdy, cal_edge;
    wire [4:0] cal_tap;
    wire [1:0] cal_lat;
    sdram_burst_xc7 #(.CLK_PS(CLK_DIV * 1000)) mem (
        .clk(clk), .clk_ref(clk_ref), .rst_n(srst_n), .ref_rst(~locked), .ref_hold(1'b0),
        .dly_rdy(dly_rdy),
        .cmd_valid(cmd_valid), .cmd_ready(cmd_ready), .cmd_we(cmd_we),
        .cmd_addr(cmd_addr), .cmd_len(cmd_len),
        .wr_valid(wr_valid), .wr_ready(wr_ready), .wr_data(wr_data), .wr_be(wr_be),
        .rd_valid(rd_valid), .rd_data(rd_data), .rd_last(rd_last),
        .init_done(init_done), .cal_req(1'b0), .cal_busy(cal_busy),
        .cal_ok(cal_ok), .cal_tap(cal_tap), .cal_edge(cal_edge), .cal_lat(cal_lat),
        .sdram_clk(sdram_clk), .sdram_cke(sdram_cke), .sdram_cs_n(sdram_cs_n),
        .sdram_ras_n(sdram_ras_n), .sdram_cas_n(sdram_cas_n),
        .sdram_we_n(sdram_we_n), .sdram_ba(sdram_ba), .sdram_a(sdram_a),
        .sdram_dqm(sdram_dqm), .sdram_dq(sdram_dq)
    );

    reg [3:0] led_q;
    always @(posedge clk or negedge srst_n)
        if (!srst_n) led_q <= 4'd0;
        else led_q <= {^fold ^ m_fold ^ ^cmd_ready ^ ^wr_ready, init_done & dly_rdy,
                       cal_ok ^ cal_busy ^ cal_edge, ^cal_tap ^ ^cal_lat};
    assign led = led_q;
endmodule
