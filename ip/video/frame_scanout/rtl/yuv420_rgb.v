// yuv420_rgb — a line of 4:2:0 samples in, RGB pixels out, on a plain stream.
//
// What it does
//   The chroma upsampling and the colour conversion of `frame_scanout`,
//   as a block of their own for a display client that reads the frame
//   layout itself. One pixel per transfer on a valid/ready stream:
//
//     in   `in_y` for every pixel; `in_cb` and `in_cr` with the EVEN
//          pixels of a line only, where they are the chroma sample that
//          pixel and the next one share; `in_sol` on a line's first
//          pixel, which is even by definition.
//     out  `out_r`, `out_g`, `out_b`, in order, two transfers of latency.
//
//   Horizontally each chroma sample is used for the two pixels it was
//   coded with (replication, not interpolation). Vertically it is the
//   caller's: present chroma line c with luma lines 2c and 2c + 1.
//
//   The arithmetic is `ycbcr_rgb`'s, exactly: see that module, and
//   README.md, "The colour conversion".
//
//   `in_ready` and `out_valid` are registers. A word accepted while the
//   output is stalled waits in a one-word skid register.
//
// What it does not do
//   No line or frame counting beyond `in_sol`, no `last`, no vertical
//   upsampling, no interpolation. `in_cb` and `in_cr` are ignored on odd
//   pixels.
module yuv420_rgb #(
    // 1 is BT.709, 0 is BT.601.
    parameter MATRIX = 1
) (
    input  wire       clk,
    input  wire       rst_n,

    input  wire       in_valid,
    output wire       in_ready,
    input  wire       in_sol,
    input  wire [7:0] in_y,
    input  wire [7:0] in_cb,
    input  wire [7:0] in_cr,

    output wire       out_valid,
    input  wire       out_ready,
    output wire [7:0] out_r,
    output wire [7:0] out_g,
    output wire [7:0] out_b
);
    // The chroma an odd pixel repeats.
    reg        odd;
    reg [7:0]  hold_cb, hold_cr;

    wire       take   = in_valid && in_ready;
    wire       is_odd = odd && !in_sol;
    wire [7:0] cb     = is_odd ? hold_cb : in_cb;
    wire [7:0] cr     = is_odd ? hold_cr : in_cr;

    // The skid register, and the two steps of the conversion.
    reg        skid_v;
    reg [23:0] skid;
    reg        v1, v2;

    wire        en        = !v2 || out_ready;
    wire        src_valid = skid_v || take;
    wire [23:0] src       = skid_v ? skid : {in_y, cb, cr};

    assign in_ready  = !skid_v;
    assign out_valid = v2;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            odd     <= 1'b0;
            hold_cb <= 8'd0;
            hold_cr <= 8'd0;
            skid_v  <= 1'b0;
            skid    <= 24'd0;
            v1      <= 1'b0;
            v2      <= 1'b0;
        end else begin
            if (take) begin
                odd <= !is_odd;
                if (!is_odd) begin
                    hold_cb <= in_cb;
                    hold_cr <= in_cr;
                end
            end
            if (en) begin
                skid_v <= 1'b0;
                v1     <= src_valid;
                v2     <= v1;
            end else if (take) begin
                skid_v <= 1'b1;
                skid   <= {in_y, cb, cr};
            end
        end
    end

    ycbcr_rgb #(.MATRIX(MATRIX)) u_rgb (
        .clk (clk), .en (en),
        .y (src[23:16]), .cb (src[15:8]), .cr (src[7:0]),
        .r (out_r), .g (out_g), .b (out_b)
    );
endmodule
