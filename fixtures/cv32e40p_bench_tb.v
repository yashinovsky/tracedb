`timescale 1ns/1ps

// 8-core PULP-style 4-state benchmark harness for OpenHW Group CV32E40P (8x cv32e40p_top).
// Exercises:
//  - Authentic 4-state power-on X reset cone (rst_ni = 0 -> 1) across 10k+ real RTL signals
//  - Real RV32IM execution per core (CSRR mhartid, MUL, DIVU, XOR/SHIFT, SW/LW, branches)
//  - Periodic OBI bus backpressure stalls (data_gnt_i / instr_gnt_i = 0) for Q4 stall scans
//  - Unreset 64b datapath pipeline register per core (stays X when valid=0 -> tests has_new_x vs has_x)
//  - Shared 32-bit tristate debug bus (tri_debug_bus = 32'hZZZZ_ZZZZ during idle windows)
//  - Configurable post-reset X fault injection (+FAULT_CYCLE=N) on core 2 OBI data read
module cv32e40p_bench_tb;
  localparam integer NUM_CORES = 8;

  reg clk = 1'b0;
  reg rst_ni = 1'b0;
  reg fetch_enable = 1'b0;

  always #5 clk = ~clk; // 10 ns period (100 MHz @ 1 ps resolution -> tick_step = 5000 ps)

  integer max_cycles = 2000;
  integer fault_cycle = 1700;
  integer cyc = 0;
  reg [1023:0] dump_path;

  // Shared 32-bit tristate debug bus (exercises IEEE 1800 Z = (aval=0, bval=1))
  reg        tri_en = 1'b0;
  reg [31:0] tri_drv = 32'h0;
  wire [31:0] tri_debug_bus = tri_en ? tri_drv : 32'hzzzz_zzzz;

  // Unreset 64-bit datapath pipeline stage (intentionally unreset -> stays 64'hX on idle cycles,
  // proving why chunk_index `has_new_x` beats static `has_x` on real 4-state ASIC datapaths!)
  reg        unreset_pipe_valid = 1'b0;
  reg [63:0] unreset_pipe_data;
  wire [63:0] unreset_pipe_obs = unreset_pipe_data;

  // Aggregate retire/activity monitor across cores
  wire [NUM_CORES-1:0] core_data_req;
  wire [NUM_CORES-1:0] core_data_gnt;
  wire [NUM_CORES-1:0] core_instr_req;
  wire [NUM_CORES-1:0] core_sleep;

  // Per-core RV32IM OBI instruction/data memory + cv32e40p_top
  genvar c;
  generate
    for (c = 0; c < NUM_CORES; c = c + 1) begin : gen_core
      wire        instr_req;
      reg         instr_gnt;
      reg         instr_rvalid;
      wire [31:0] instr_addr;
      reg  [31:0] instr_rdata;

      wire        data_req;
      reg         data_gnt;
      reg         data_rvalid;
      wire        data_we;
      wire [ 3:0] data_be;
      wire [31:0] data_addr;
      wire [31:0] data_wdata;
      reg  [31:0] data_rdata;

      wire        irq_ack;
      wire [ 4:0] irq_id;
      wire        debug_havereset;
      wire        debug_running;
      wire        debug_halted;
      wire        sleep_o;

      assign core_data_req[c]  = data_req;
      assign core_data_gnt[c]  = data_gnt;
      assign core_instr_req[c] = instr_req;
      assign core_sleep[c]     = sleep_o;

      // Instruction ROM + Data SRAM per core
      reg [31:0] imem [0:63];
      reg [31:0] dmem [0:255];
      integer k;

      initial begin
        for (k = 0; k < 64; k = k + 1) imem[k] = 32'h0000_0013; // NOP
        // Boot @ 0x0000_0000: RV32IM compute + OBI load/store + MUL + DIVU loop
        imem[ 0] = 32'hf14020f3; // csrr x1, mhartid
        imem[ 1] = 32'h13508113; // addi x2, x1, 0x135
        imem[ 2] = 32'h20000193; // addi x3, x0, 0x200
        imem[ 3] = 32'h00700213; // addi x4, x0, 7
        imem[ 4] = 32'h00000293; // addi x5, x0, 0
        imem[ 5] = 32'h01000313; // addi x6, x0, 16
        imem[ 6] = 32'h024103b3; // mul  x7, x2, x4
        imem[ 7] = 32'h02b38393; // addi x7, x7, 0x2b
        imem[ 8] = 32'h00714133; // xor  x2, x2, x7
        imem[ 9] = 32'h00515413; // srli x8, x2, 5
        imem[10] = 32'h00814133; // xor  x2, x2, x8
        imem[11] = 32'h00229493; // slli x9, x5, 2
        imem[12] = 32'h00918533; // add  x10, x3, x9
        imem[13] = 32'h00252023; // sw   x2, 0(x10)
        imem[14] = 32'h00052583; // lw   x11, 0(x10)
        imem[15] = 32'h00328613; // addi x12, x5, 3
        imem[16] = 32'h02c5d6b3; // divu x13, x11, x12
        imem[17] = 32'h00d10133; // add  x2, x2, x13
        imem[18] = 32'h00128293; // addi x5, x5, 1
        imem[19] = 32'hfc6296e3; // bne  x5, x6, -52
        imem[20] = 32'h00000293; // addi x5, x0, 0
        imem[21] = 32'hfc5ff06f; // jal  x0, -60

        for (k = 0; k < 256; k = k + 1) dmem[k] = 32'h1000_0000 + (c << 16) + k;
      end

      // Deterministic OBI grant backpressure (1-in-8 cycle stall, staggered per core)
      wire instr_stall = ((cyc + c * 3) % 13 == 0);
      wire data_stall  = ((cyc + c * 5) % 7 == 0) || ((cyc + c * 5) % 7 == 1);

      always @(*) begin
        instr_gnt = rst_ni & instr_req & (~instr_stall);
        data_gnt  = rst_ni & data_req  & (~data_stall);
      end

      reg [31:0] fault_fired;

      always @(posedge clk or negedge rst_ni) begin
        if (!rst_ni) begin
          instr_rvalid <= 1'b0;
          instr_rdata  <= 32'h0000_0013;
          data_rvalid  <= 1'b0;
          data_rdata   <= 32'h0;
          fault_fired  <= 32'h0;
        end else begin
          // OBI instruction channel (1-cycle response after req && gnt)
          instr_rvalid <= instr_req & instr_gnt;
          if (instr_req & instr_gnt) begin
            instr_rdata <= imem[instr_addr[7:2]];
          end

          // OBI data channel (1-cycle response after req && gnt)
          data_rvalid <= data_req & data_gnt;
          if (data_req & data_gnt) begin
            if (data_we) begin
              if (data_be[0]) dmem[data_addr[9:2]][ 7: 0] <= data_wdata[ 7: 0];
              if (data_be[1]) dmem[data_addr[9:2]][15: 8] <= data_wdata[15: 8];
              if (data_be[2]) dmem[data_addr[9:2]][23:16] <= data_wdata[23:16];
              if (data_be[3]) dmem[data_addr[9:2]][31:24] <= data_wdata[31:24];
              data_rdata <= 32'h0;
            end else begin
              // Inject genuine post-reset 4-state X bug into core 2 on first LW >= fault_cycle!
              if (c == 2 && fault_cycle > 0 && cyc >= fault_cycle && fault_fired == 0) begin
                data_rdata  <= 32'hdead_xxxx;
                fault_fired <= cyc;
              end else begin
                data_rdata <= dmem[data_addr[9:2]];
              end
            end
          end
        end
      end

      cv32e40p_top #(
          .COREV_PULP      (0),
          .COREV_CLUSTER   (0),
          .FPU             (0),
          .FPU_ADDMUL_LAT  (0),
          .FPU_OTHERS_LAT  (0),
          .ZFINX           (0),
          .NUM_MHPMCOUNTERS(1)
      ) u_core (
          .clk_i               (clk),
          .rst_ni              (rst_ni),
          .pulp_clock_en_i     (1'b1),
          .scan_cg_en_i        (1'b0),
          .boot_addr_i         (32'h0000_0000),
          .mtvec_addr_i        (32'h0000_0000),
          .dm_halt_addr_i      (32'h1a11_0800),
          .hart_id_i           (c),
          .dm_exception_addr_i (32'h1a11_0808),
          .instr_req_o         (instr_req),
          .instr_gnt_i         (instr_gnt),
          .instr_rvalid_i      (instr_rvalid),
          .instr_addr_o        (instr_addr),
          .instr_rdata_i       (instr_rdata),
          .data_req_o          (data_req),
          .data_gnt_i          (data_gnt),
          .data_rvalid_i       (data_rvalid),
          .data_we_o           (data_we),
          .data_be_o           (data_be),
          .data_addr_o         (data_addr),
          .data_wdata_o        (data_wdata),
          .data_rdata_i        (data_rdata),
          .irq_i               (32'h0),
          .irq_ack_o           (irq_ack),
          .irq_id_o            (irq_id),
          .debug_req_i         (1'b0),
          .debug_havereset_o   (debug_havereset),
          .debug_running_o     (debug_running),
          .debug_halted_o      (debug_halted),
          .fetch_enable_i      (fetch_enable),
          .core_sleep_o        (sleep_o)
      );
    end
  endgenerate

  // Drive tristate debug bus and unreset datapath pipeline stage
  always @(posedge clk) begin
    if (!rst_ni) begin
      tri_en             <= 1'b0;
      tri_drv            <= 32'h0;
      unreset_pipe_valid <= 1'b0;
    end else begin
      // High-Z during idle windows; driven every 16 cycles
      tri_en  <= (cyc[3:0] == 4'h5) || (cyc[3:0] == 4'h6);
      tri_drv <= {16'hA500, cyc[15:0]};

      // Unreset datapath: remains 64'hX throughout idle cycles (never transitions non-X->X once X!)
      unreset_pipe_valid <= 1'b0;
      if (unreset_pipe_valid) begin
        unreset_pipe_data <= {32'hCAFE_BABE, tri_drv};
      end
    end
  end

  integer data_txns = 0;

  always @(posedge clk) begin
    if (rst_ni) begin
      if (core_data_req[0] && core_data_gnt[0]) data_txns <= data_txns + 1;
    end
  end

  initial begin
    if (!$value$plusargs("CYCLES=%d", max_cycles)) max_cycles = 2000;
    if (!$value$plusargs("FAULT_CYCLE=%d", fault_cycle)) fault_cycle = (max_cycles * 85) / 100;
`ifndef SYNTHESIS
    if (!$value$plusargs("OUT=%s", dump_path)) dump_path = "traces/cv32e40p_smoke.fst";
    $dumpfile(dump_path);
    $dumpvars(0, cv32e40p_bench_tb);
`endif

    rst_ni       = 1'b0;
    fetch_enable = 1'b0;
    repeat (10) @(posedge clk);
    rst_ni       = 1'b1;
    repeat (2) @(posedge clk);
    fetch_enable = 1'b1;

    for (cyc = 0; cyc < max_cycles; cyc = cyc + 1) begin
      @(posedge clk);
    end

    $display("CV32E40P %0d-core 4-state sim complete: cycles=%0d core0_data_txns=%0d fault_cycle=%0d",
             NUM_CORES, max_cycles, data_txns, fault_cycle);
    $finish;
  end
endmodule
