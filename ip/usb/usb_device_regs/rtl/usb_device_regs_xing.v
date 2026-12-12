// usb_device_regs_xing — one request and its answer between two clocks.
//
// What it does
//   The `a` side asks and the `b` side answers, each in its own clock,
//   with no relation between the two assumed: any ratio, either one the
//   faster.
//
//     a_go      one clock, with `a_req`: the request. Ignored while
//               `a_busy` is high
//     b_go      one clock, some `b_clk`s later, with `b_req` holding what
//               `a_req` was
//     b_done    one clock, whenever the `b` side has its answer, which it
//               holds on `b_ans` from then until the next `b_go`
//     a_done    one clock, some `a_clk`s later, with `a_ans` holding the
//               answer; `a_busy` falls with it
//
//   Two single bits cross, each through two flip-flops (`cdc_sync`): a
//   request toggle from `a` to `b` and an answer toggle from `b` to `a`.
//   The words do not go through synchronisers; they are **held still**
//   instead. `a_hold` is loaded in the clock the request toggle flips and
//   not again until the answer has come home; `b_req` takes it in the
//   clock the `b` side first sees the toggle, which is at least one whole
//   `b_clk` period after `a_hold` last changed. `b_ans` is the `b` side's
//   to hold, and `a_ans` takes it the same way. So every flip-flop that
//   takes a word from the other clock takes one that stopped moving a
//   period ago, and what the two toggles' synchronisers settle is only
//   *when*.
//
//   The four crossings, for a constraint file — each from flip-flops to
//   flip-flops with no logic between:
//
//     a_tgl          -> u_fwd  (cdc_sync)   no timing relation
//     b_tgl          -> u_back (cdc_sync)   no timing relation
//     a_hold         -> b_req               at most one `b_clk` period
//     b_ans (driver) -> a_ans               at most one `a_clk` period
//
// What it does not do
//   One request at a time: there is no queue, and `a_go` under `a_busy` is
//   dropped. Nothing bounds how long the `b` side takes; a requester that
//   cannot wait for ever counts for itself, and must then leave the
//   request it gave up on to finish — `a_busy` stays high until it has.
//
//   The two resets are each their own clock's. A request made while the
//   `b` side is still in reset is taken when it comes out.
module usb_device_regs_xing #(
    parameter REQ_W = 8,
    parameter ANS_W = 8
) (
    input  wire             a_clk,
    input  wire             a_rst_n,
    input  wire             a_go,
    input  wire [REQ_W-1:0] a_req,
    output wire             a_busy,
    output reg              a_done,
    output reg  [ANS_W-1:0] a_ans,

    input  wire             b_clk,
    input  wire             b_rst_n,
    output reg              b_go,
    output reg  [REQ_W-1:0] b_req,
    input  wire             b_done,
    input  wire [ANS_W-1:0] b_ans
);
    reg              a_tgl;
    reg  [REQ_W-1:0] a_hold;
    reg              a_seen;
    wire             a_back;

    reg              b_tgl;
    reg              b_seen;
    wire             b_fwd;

    assign a_busy = (a_tgl != a_seen);

    cdc_sync #(
        .WIDTH  (1),
        .STAGES (2),
        .INIT   (0)
    ) u_fwd (
        .clk   (b_clk),
        .rst_n (b_rst_n),
        .d     (a_tgl),
        .q     (b_fwd)
    );

    cdc_sync #(
        .WIDTH  (1),
        .STAGES (2),
        .INIT   (0)
    ) u_back (
        .clk   (a_clk),
        .rst_n (a_rst_n),
        .d     (b_tgl),
        .q     (a_back)
    );

    always @(posedge a_clk or negedge a_rst_n) begin
        if (!a_rst_n) begin
            a_tgl  <= 1'b0;
            a_hold <= {REQ_W{1'b0}};
            a_seen <= 1'b0;
            a_done <= 1'b0;
            a_ans  <= {ANS_W{1'b0}};
        end else begin
            a_done <= 1'b0;
            if (a_go && !a_busy) begin
                a_hold <= a_req;
                a_tgl  <= ~a_tgl;
            end
            if (a_back != a_seen) begin
                // The answer toggle has moved: the answer has been still
                // for a period at least.
                a_seen <= a_back;
                a_ans  <= b_ans;
                a_done <= 1'b1;
            end
        end
    end

    always @(posedge b_clk or negedge b_rst_n) begin
        if (!b_rst_n) begin
            b_tgl  <= 1'b0;
            b_seen <= 1'b0;
            b_go   <= 1'b0;
            b_req  <= {REQ_W{1'b0}};
        end else begin
            b_go <= 1'b0;
            if (b_fwd != b_seen) begin
                b_seen <= b_fwd;
                b_req  <= a_hold;
                b_go   <= 1'b1;
            end
            // The answer toggle is set to the request it answers and not
            // flipped, so a `b_done` nothing asked for moves nothing.
            if (b_done) b_tgl <= b_seen;
        end
    end
endmodule
