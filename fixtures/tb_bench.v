`timescale 1ns / 1ps

module tb_bench;
    reg clk = 1'b0;
    reg resetn = 1'b0;
    wire trap;

    wire        mem_valid;
    wire        mem_instr;
    reg         mem_ready = 1'b0;
    wire [31:0] mem_addr;
    wire [31:0] mem_wdata;
    wire [ 3:0] mem_wstrb;
    reg  [31:0] mem_rdata = 32'h0000_0000;

    // Explicit 4-state tri-state probe bus (exercises Z and X in Workload S/M/L)
    reg         tri_oe = 1'b1;
    reg  [31:0] tri_drv = 32'h0000_0000;
    wire [31:0] tri_bus = tri_oe ? tri_drv : 32'hZZZZ_ZZZZ;

    // 128-bit wide bus to exercise >64-bit Binary fallback path
    reg  [127:0] wide_trace_bus = 128'h0;

    picorv32 #(
        .ENABLE_COUNTERS(1),
        .ENABLE_COUNTERS64(1),
        .ENABLE_REGS_16_31(1),
        .ENABLE_REGS_DUALPORT(1),
        .ENABLE_MUL(1),
        .ENABLE_DIV(1),
        .REGS_INIT_ZERO(1),
        .CATCH_MISALIGN(1),
        .CATCH_ILLINSN(1)
    ) uut (
        .clk       (clk),
        .resetn    (resetn),
        .trap      (trap),
        .mem_valid (mem_valid),
        .mem_instr (mem_instr),
        .mem_ready (mem_ready),
        .mem_addr  (mem_addr),
        .mem_wdata (mem_wdata),
        .mem_wstrb (mem_wstrb),
        .mem_rdata (mem_rdata),
        .pcpi_wr   (1'b0),
        .pcpi_rd   (32'h0),
        .pcpi_wait (1'b0),
        .pcpi_ready(1'b0),
        .irq       (32'h0)
    );

    // 256-word (1 KB) SRAM with looping RV32IM firmware
    reg [31:0] mem [0:255];
    integer i;
    initial begin
        for (i = 0; i < 256; i = i + 1)
            mem[i] = 32'h0000_0013; // nop (addi x0, x0, 0)

        // Small deterministic RV32IM loop:
        // 0x00: addi x1, x0, 1         -> 00100093
        // 0x04: addi x2, x0, 3         -> 00300113
        // 0x08: addi x3, x0, 128       -> 08000193 (data base addr 0x80)
        // loop (0x0c):
        // 0x0c: add  x1, x1, x2        -> 002080b3
        // 0x10: mul  x4, x1, x2        -> 02208233
        // 0x14: xor  x5, x4, x1        -> 001242b3
        // 0x18: sw   x5, 0(x3)         -> 0051a023
        // 0x1c: lw   x6, 0(x3)         -> 0001a303
        // 0x20: addi x2, x2, 1         -> 00110113
        // 0x24: jal  x0, -24 (0x0c)    -> fe9ff06f
        mem[0] = 32'h0010_0093;
        mem[1] = 32'h0030_0113;
        mem[2] = 32'h0800_0193;
        mem[3] = 32'h0020_80b3;
        mem[4] = 32'h0220_8233;
        mem[5] = 32'h0012_42b3;
        mem[6] = 32'h0051_a023;
        mem[7] = 32'h0001_a303;
        mem[8] = 32'h0011_0113;
        mem[9] = 32'hfe9f_f06f;
    end

    reg [63:0] cycle = 64'd0;
    reg [63:0] max_cycles = 64'd100000;
    reg [63:0] x_fault_cycle = 64'd8500000;
    reg [63:0] z_window_cycle = 64'd500;
    string dump_file;
    reg [1:0] wait_cnt = 2'd0;

    initial begin
        if ($value$plusargs("CYCLES=%d", max_cycles)) begin end
        if ($value$plusargs("X_FAULT_CYCLE=%d", x_fault_cycle)) begin end
        if ($value$plusargs("Z_WINDOW_CYCLE=%d", z_window_cycle)) begin end
        if ($value$plusargs("DUMP=%s", dump_file)) begin
            $dumpfile(dump_file);
            $dumpvars(0, tb_bench);
        end
    end

    always #5 clk = ~clk; // 10 ns period (100 MHz)

    always @(posedge clk) begin
        cycle <= cycle + 64'd1;

        if (cycle == 64'd8)
            resetn <= 1'b1;

        // Deterministic Z-window probe for 4-state verification
        if (cycle >= z_window_cycle && cycle < z_window_cycle + 64'd4) begin
            tri_oe <= 1'b0;
        end else begin
            tri_oe <= 1'b1;
            tri_drv <= {cycle[15:0], mem_addr[15:0]};
        end

        // Wide 128-bit bus updates periodically
        if (cycle[3:0] == 4'd0) begin
            if (cycle >= x_fault_cycle && cycle < x_fault_cycle + 64'd4)
                wide_trace_bus <= {32'hXXXX_XXXX, mem_addr, mem_wdata, cycle[31:0]};
            else
                wide_trace_bus <= {cycle[31:0], mem_addr, mem_wdata, mem_rdata};
        end

        // Simple SRAM with periodic 1-cycle stall so mem_valid && !mem_ready occurs
        mem_ready <= 1'b0;
        if (mem_valid && !mem_ready) begin
            if (wait_cnt == 2'd0 && cycle[2:0] == 3'd3) begin
                wait_cnt <= 2'd1; // 1-cycle wait state (stall)
            end else begin
                wait_cnt <= 2'd0;
                mem_ready <= 1'b1;
                if (|mem_wstrb) begin
                    if (mem_wstrb[0]) mem[mem_addr[9:2]][ 7: 0] <= mem_wdata[ 7: 0];
                    if (mem_wstrb[1]) mem[mem_addr[9:2]][15: 8] <= mem_wdata[15: 8];
                    if (mem_wstrb[2]) mem[mem_addr[9:2]][23:16] <= mem_wdata[23:16];
                    if (mem_wstrb[3]) mem[mem_addr[9:2]][31:24] <= mem_wdata[31:24];
                    mem_rdata <= 32'h0000_0000;
                end else begin
                    if (cycle >= x_fault_cycle && cycle < x_fault_cycle + 64'd4)
                        mem_rdata <= 32'hXXXX_XXXX;
                    else
                        mem_rdata <= mem[mem_addr[9:2]];
                end
            end
        end

        if (cycle >= max_cycles) begin
            $display("DONE cycles=%0d trap=%0d", cycle, trap);
            $finish;
        end
    end
endmodule
