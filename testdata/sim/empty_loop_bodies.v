// A loop whose body is empty still does everything else a loop does:
// a `for` runs its step until its condition is false, so the variable
// ends at the bound; a `repeat` counts down; a `while` re-tests its
// condition. tests/sim_empty_loops.rs runs this. The event simulator once
// dropped a loop with an empty body after its initialiser, leaving `i`
// at 0, which the compiled engine (correctly 4) disagreed with.
module tb;
  integer i, j, k, n;
  reg clk = 0, rst_n = 0;
  always @(posedge clk or negedge rst_n)
    if (!rst_n)
      for (i = 0; i < 4; i = i + 1) begin
      end
  initial begin
    for (j = 3; j < 10; j = j + 2) begin end
    n = 0;
    repeat (5) begin end
    k = 0;
    while (k > 1) begin end
    for (n = 0; n < 6; n = n + 1) ;
    #1 rst_n = 1; #1 rst_n = 0; #1;
    $display("i=%0d j=%0d k=%0d n=%0d", i, j, k, n);
    $finish;
  end
endmodule
