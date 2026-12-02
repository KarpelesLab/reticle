// usb_hid_cfg — a configuration descriptor, walked as it arrives, for the
// one thing a HID host wants out of it: an interface of the HID class and
// the interrupt IN endpoint its reports come out of.
//
// What it does
//   A configuration descriptor is a run of descriptors, each beginning with
//   its own length and its type (USB 2.0 §9.5, §9.6.3), so walking it needs
//   a count of bytes left in the one being read and nothing else. Three
//   types matter and the rest are stepped over by their length:
//
//     04h  interface (USB 2.0 Table 9-12). Byte 2 is bInterfaceNumber,
//          byte 5 bInterfaceClass — `03h` is HID (HID 1.11 §4.1) — byte 6
//          bInterfaceSubClass, where 1 is the boot subclass (§4.2), and
//          byte 7 bInterfaceProtocol, where 1 is a keyboard (§4.3).
//     21h  HID (HID 1.11 §6.2.1). Byte 6 is the type of the first class
//          descriptor it lists, `22h` for a report descriptor, and bytes 7
//          and 8 are that descriptor's length.
//     05h  endpoint (USB 2.0 Table 9-13). Byte 2 is bEndpointAddress with
//          the direction in bit 7, byte 3 bmAttributes with the transfer
//          type in its low two bits — 3 is interrupt — and byte 6 is
//          bInterval, in frames for a full- or low-speed device.
//
//   **The first HID interface that has an interrupt IN endpoint is the
//   one**, and once it has been found nothing after it is looked at. A HID
//   interface with no such endpoint — the specification requires one
//   (§4.4), and a descriptor cut short by the reader's own limit can lack
//   it — is dropped when the next interface begins.
//
// What it does not do
//   It does not choose between interfaces: a keyboard with a second
//   interface for its media keys gives the keyboard, and a device whose
//   first HID interface is not the interesting one gives that. Alternate
//   settings are not told apart from the interfaces they are alternates of.
//   A HID descriptor that lists something other than a report descriptor
//   first gives no length, and `rdesc_len` is then zero.
//
//   `rdesc_len` is `LEN_W` bits and **saturates**: a report descriptor
//   longer than that many bits can say is asked for at the largest length
//   they can, which reads the front of it.
module usb_hid_cfg #(
    parameter integer LEN_W = 10
) (
    input  wire       clk,
    input  wire       rst_n,

    // `start` forgets everything, for a new read of the descriptor. Then
    // one byte a `valid`, in order from the first.
    input  wire       start,
    input  wire       valid,
    input  wire [7:0] data,

    output wire             found,
    output wire [7:0]       iface,
    output wire             boot_kbd,
    output wire [3:0]       ep,
    output wire [7:0]       interval,
    output wire [LEN_W-1:0] rdesc_len
);
    // What the descriptor being read is.
    localparam [1:0] D_OTHER = 2'd0;
    localparam [1:0] D_IFACE = 2'd1;
    localparam [1:0] D_HID   = 2'd2;
    localparam [1:0] D_ENDP  = 2'd3;

    // Bytes of this descriptor still to come, and the index of the next.
    // The index stops at 15: nothing here reads past byte 8.
    reg [7:0] left;
    reg [3:0] di;
    reg [1:0] kind;

    // The interface being read, until its last interesting byte says
    // whether it is one to keep.
    reg [7:0] if_num;
    reg       if_hid;
    reg       if_boot;
    // Inside a HID interface that has not yet shown its endpoint.
    reg       in_hid;
    // The endpoint being read.
    reg [3:0] ep_num;
    reg       ep_in;
    reg       ep_int;
    reg       is_report;

    reg             found_q;
    reg [7:0]       iface_q;
    reg             boot_q;
    reg [3:0]       ep_q;
    reg [7:0]       interval_q;
    reg [LEN_W-1:0] rlen_q;

    assign found     = found_q;
    assign iface     = iface_q;
    assign boot_kbd  = boot_q;
    assign ep        = ep_q;
    assign interval  = interval_q;
    assign rdesc_len = rlen_q;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            left       <= 8'd0;
            di         <= 4'd0;
            kind       <= D_OTHER;
            if_num     <= 8'd0;
            if_hid     <= 1'b0;
            if_boot    <= 1'b0;
            in_hid     <= 1'b0;
            ep_num     <= 4'd0;
            ep_in      <= 1'b0;
            ep_int     <= 1'b0;
            is_report  <= 1'b0;
            found_q    <= 1'b0;
            iface_q    <= 8'd0;
            boot_q     <= 1'b0;
            ep_q       <= 4'd0;
            interval_q <= 8'd0;
            rlen_q     <= 0;
        end else if (start) begin
            left    <= 8'd0;
            di      <= 4'd0;
            kind    <= D_OTHER;
            in_hid  <= 1'b0;
            found_q <= 1'b0;
            rlen_q  <= 0;
        end else if (valid) begin
            if (left == 8'd0) begin
                // bLength: this byte and `data - 1` more. A length of
                // zero is not a descriptor; the next byte is tried.
                left <= (data == 8'd0) ? 8'd0 : (data - 8'd1);
                di   <= 4'd1;
                kind <= D_OTHER;
            end else begin
                left <= left - 8'd1;
                if (di != 4'd15) di <= di + 4'd1;
                if (di == 4'd1) begin
                    kind <= (data == 8'h04) ? D_IFACE
                          : (data == 8'h21) ? D_HID
                          : (data == 8'h05) ? D_ENDP
                                            : D_OTHER;
                end else if (!found_q) begin
                    case (kind)
                        D_IFACE: begin
                            if (di == 4'd2) if_num  <= data;
                            if (di == 4'd5) if_hid  <= (data == 8'h03);
                            if (di == 4'd6) if_boot <= (data == 8'h01);
                            if (di == 4'd7) begin
                                // A new interface: whichever one was
                                // being looked at is over.
                                in_hid <= if_hid;
                                if (if_hid) begin
                                    iface_q <= if_num;
                                    boot_q  <= if_boot & (data == 8'h01);
                                    rlen_q  <= 0;
                                end
                            end
                        end
                        D_HID: begin
                            if (in_hid) begin
                                if (di == 4'd6) is_report <= (data == 8'h22);
                                if (di == 4'd7 && is_report)
                                    rlen_q[7:0] <= data;
                                if (di == 4'd8 && is_report) begin
                                    if (data[7:LEN_W-8] != 0)
                                        rlen_q <= {LEN_W{1'b1}};
                                    else
                                        rlen_q[LEN_W-1:8] <= data[LEN_W-9:0];
                                end
                            end
                        end
                        D_ENDP: begin
                            if (in_hid) begin
                                if (di == 4'd2) begin
                                    ep_num <= data[3:0];
                                    ep_in  <= data[7];
                                end
                                if (di == 4'd3) ep_int <= (data[1:0] == 2'b11);
                                if (di == 4'd6 && ep_in && ep_int) begin
                                    found_q    <= 1'b1;
                                    ep_q       <= ep_num;
                                    interval_q <= data;
                                end
                            end
                        end
                        default: begin
                            // Some other descriptor, stepped over.
                        end
                    endcase
                end
            end
        end
    end
endmodule
