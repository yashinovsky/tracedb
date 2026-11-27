// Standalone FP16 GEMM benchmark testbench for PULP RedMulE (redmule_mm_wrap).
// Drives back-to-back 32x32x32 FP16 GEMM jobs over HWPE MMIO with a 288-bit TCDM SRAM.
`include "hci_helpers.svh"

module redmule_bench_tb
  import fpnew_pkg::*;
  import redmule_pkg::*;
  import hci_package::*;
  import hwpe_ctrl_package::*;
  import hwpe_stream_package::*;
#(
  parameter int unsigned Height      = 8,
  parameter int unsigned Width       = 8,
  parameter int unsigned NumPipeRegs = 1
)(
  input  logic        clk_i,
  input  logic        rst_ni,
  output logic [31:0] jobs_done_o,
  output logic        busy_o
);

  localparam int unsigned ID           = 4;
  localparam int unsigned RedmuleDataW = Height * (NumPipeRegs + 1) * 16; // 256 bits
  localparam int unsigned DW           = RedmuleDataW + 32;               // 288 bits (9 x 32b words)
  localparam int unsigned MP           = DW / 32;                         // 9 word banks
  localparam int unsigned UW           = hci_package::DEFAULT_UW;
  localparam int unsigned MEM_WORDS    = 32768;                           // 128 KB TCDM

  localparam hci_size_parameter_t HciSizeTcdm = '{
    DW:  DW,
    AW:  hci_package::DEFAULT_AW,
    BW:  hci_package::DEFAULT_BW,
    UW:  UW,
    IW:  hci_package::DEFAULT_IW,
    EW:  hci_package::DEFAULT_EW,
    EHW: hci_package::DEFAULT_EHW,
    FD:  hci_package::DEFAULT_FD
  };

  hci_core_intf #(.DW(DW), .UW(UW))      redmule_tcdm (.clk(clk_i));
  hwpe_ctrl_intf_periph #(.ID_WIDTH(ID)) periph       (.clk(clk_i));

  logic redmule_busy;
  logic redmule_evt;
  assign busy_o = redmule_busy;

  // Exposed top-level TCDM handshake signals for protocol stall benchmarks (Q4)
  logic tcdm_req_mon;
  logic tcdm_gnt_mon;
  assign tcdm_req_mon = redmule_tcdm.req;
  assign tcdm_gnt_mon = redmule_tcdm.gnt;

  // Instantiate RedMulE FP16 GEMM accelerator
  redmule_mm_wrap #(
    .HCI_SIZE_tcdm           ( HciSizeTcdm  ),
    .DataW                   ( RedmuleDataW ),
    .MisalignedAccessSupport ( 1            ),
    .EnableReordering        ( 1'b0         ),
    .FpFormat                ( FP16         ),
    .Height                  ( Height       ),
    .Width                   ( Width        ),
    .NumPipeRegs             ( NumPipeRegs  )
  ) i_redmule_wrap (
    .clk_i       ( clk_i        ),
    .rst_ni      ( rst_ni       ),
    .test_mode_i ( 1'b0         ),
    .busy_o      ( redmule_busy ),
    .evt_o       ( redmule_evt  ),
    .sync_o      (              ),
    .sync_i      ( 1'b0         ),
    .tcdm        ( redmule_tcdm ),
    .target      ( periph       )
  );

  // -------------------------------------------------------------------------
  // 288-bit TCDM SRAM initialized with high-entropy normal IEEE-754 FP16 data
  // (exponents 0x0C..0x10 => magnitudes ~0.0625..2.0, zero NaNs/Infs)
  // -------------------------------------------------------------------------
  logic [31:0] sram [0:MEM_WORDS-1];
  logic [31:0] stall_ctr;

  initial begin
    logic [31:0] rng;
    rng = 32'hACE1_BEEF;
    for (int i = 0; i < MEM_WORDS; i++) begin
      logic [15:0] h0, h1;
      rng = {rng[30:0], rng[31] ^ rng[21] ^ rng[1] ^ rng[0]};
      h0 = {rng[15], 5'd12 + {3'b0, rng[14:13]}, rng[9:0]};
      rng = {rng[30:0], rng[31] ^ rng[21] ^ rng[1] ^ rng[0]};
      h1 = {rng[15], 5'd12 + {3'b0, rng[14:13]}, rng[9:0]};
      sram[i] = {h1, h0};
    end
  end

  // Periodic 1-in-16 TCDM backpressure stall when accelerator requests memory
  logic stall_now;
  assign stall_now = (stall_ctr[3:0] == 4'hF);

  assign redmule_tcdm.gnt = redmule_tcdm.req & ~stall_now;

  logic [DW-1:0] tcdm_rdata_q;
  logic          tcdm_rvalid_q;
  logic [hci_package::iomsb(UW):0] tcdm_ruser_q;
  logic [hci_package::iomsb(hci_package::DEFAULT_IW):0] tcdm_rid_q;

  assign redmule_tcdm.r_data  = tcdm_rdata_q;
  assign redmule_tcdm.r_valid = tcdm_rvalid_q;
  assign redmule_tcdm.r_opc   = 1'b0;
  assign redmule_tcdm.r_user  = tcdm_ruser_q;
  assign redmule_tcdm.r_id    = tcdm_rid_q;

  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) begin
      stall_ctr     <= 32'd0;
      tcdm_rdata_q  <= '0;
      tcdm_rvalid_q <= 1'b0;
      tcdm_ruser_q  <= '0;
      tcdm_rid_q    <= '0;
    end else begin
      stall_ctr     <= stall_ctr + 32'd1;
      tcdm_rvalid_q <= redmule_tcdm.req & redmule_tcdm.gnt;
      tcdm_ruser_q  <= redmule_tcdm.user;
      tcdm_rid_q    <= redmule_tcdm.id;

      if (redmule_tcdm.req && redmule_tcdm.gnt) begin
        logic [14:0] base_w;
        base_w = redmule_tcdm.add[16:2];
        for (int ii = 0; ii < MP; ii++) begin
          logic [14:0] widx;
          widx = base_w + 15'(ii);
          if (redmule_tcdm.wen) begin
            // Read
            tcdm_rdata_q[ii*32 +: 32] <= sram[widx];
          end else begin
            // Write with byte enables
            logic [31:0] old_w, new_w;
            old_w = sram[widx];
            new_w = redmule_tcdm.data[ii*32 +: 32];
            for (int b = 0; b < 4; b++) begin
              if (redmule_tcdm.be[ii*4 + b])
                old_w[b*8 +: 8] = new_w[b*8 +: 8];
            end
            sram[widx] <= old_w;
            tcdm_rdata_q[ii*32 +: 32] <= old_w;
          end
        end
      end
    end
  end

  // -------------------------------------------------------------------------
  // HWPE MMIO Controller FSM: launches back-to-back 32x32x32 FP16 GEMM jobs
  // -------------------------------------------------------------------------
  typedef enum logic [3:0] {
    ST_SOFT_CLEAR,
    ST_ACQUIRE_REQ,
    ST_ACQUIRE_WAIT,
    ST_WR_X_ADDR,
    ST_WR_W_ADDR,
    ST_WR_Z_ADDR,
    ST_WR_MCFG0,
    ST_WR_MCFG1,
    ST_WR_MCFG2,
    ST_WR_MCFG3,
    ST_TRIGGER,
    ST_WAIT_DONE
  } fsm_e;

  fsm_e        state_q;
  logic [31:0] jobs_done_q;
  assign jobs_done_o = jobs_done_q;

  // M=32, N=32, K=32 FP16 GEMM (GEMM=1, Float16=1 in/out)
  localparam logic [31:0] MCFG0_VAL = (32'd32 << 16) | 32'd32;
  localparam logic [31:0] MCFG1_VAL = 32'd32 | (32'd1 << 20) | (32'd1 << 23) | (32'd1 << 25);

  // Rotate X/W/Z offsets cleanly across jobs so SRAM contents vary continuously
  logic [31:0] x_addr, w_addr, z_addr;
  assign x_addr = 32'h0000_0000 + {22'd0, jobs_done_q[2:0], 7'd0};
  assign w_addr = 32'h0000_4000 + {22'd0, jobs_done_q[2:0], 7'd0};
  assign z_addr = 32'h0000_8000;

  always_comb begin
    periph.req  = 1'b0;
    periph.wen  = 1'b1; // 1 = read, 0 = write
    periph.be   = 4'hF;
    periph.add  = 32'h0;
    periph.data = 32'h0;
    periph.id   = '0;

    unique case (state_q)
      ST_SOFT_CLEAR: begin
        periph.req  = 1'b1;
        periph.wen  = 1'b0;
        periph.add  = 32'h0010_0014; // soft_clear
        periph.data = 32'h0;
      end
      ST_ACQUIRE_REQ: begin
        periph.req  = 1'b1;
        periph.wen  = 1'b1;
        periph.add  = 32'h0010_0004; // acquire
      end
      ST_WR_X_ADDR: begin
        periph.req  = 1'b1;
        periph.wen  = 1'b0;
        periph.add  = 32'h0010_002C; // marith0 (X)
        periph.data = x_addr;
      end
      ST_WR_W_ADDR: begin
        periph.req  = 1'b1;
        periph.wen  = 1'b0;
        periph.add  = 32'h0010_0030; // marith1 (W)
        periph.data = w_addr;
      end
      ST_WR_Z_ADDR: begin
        periph.req  = 1'b1;
        periph.wen  = 1'b0;
        periph.add  = 32'h0010_0034; // marith2 (Z)
        periph.data = z_addr;
      end
      ST_WR_MCFG0: begin
        periph.req  = 1'b1;
        periph.wen  = 1'b0;
        periph.add  = 32'h0010_0020; // mcnfig0
        periph.data = MCFG0_VAL;
      end
      ST_WR_MCFG1: begin
        periph.req  = 1'b1;
        periph.wen  = 1'b0;
        periph.add  = 32'h0010_0024; // mcnfig1
        periph.data = MCFG1_VAL;
      end
      ST_WR_MCFG2: begin
        periph.req  = 1'b1;
        periph.wen  = 1'b0;
        periph.add  = 32'h0010_0028; // mcnfig2
        periph.data = 32'h0;
      end
      ST_WR_MCFG3: begin
        periph.req  = 1'b1;
        periph.wen  = 1'b0;
        periph.add  = 32'h0010_003C; // mcnfig3
        periph.data = 32'h0;
      end
      ST_TRIGGER: begin
        periph.req  = 1'b1;
        periph.wen  = 1'b0;
        periph.add  = 32'h0010_0000; // commit_trigger
        periph.data = 32'h0;
      end
      default: ;
    endcase
  end

  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) begin
      state_q     <= ST_SOFT_CLEAR;
      jobs_done_q <= 32'd0;
    end else begin
      unique case (state_q)
        ST_SOFT_CLEAR:   if (periph.gnt) state_q <= ST_ACQUIRE_REQ;
        ST_ACQUIRE_REQ:  if (periph.gnt) state_q <= ST_ACQUIRE_WAIT;
        ST_ACQUIRE_WAIT: begin
          if (periph.r_valid) begin
            if (!periph.r_data[31]) state_q <= ST_WR_X_ADDR;
            else                    state_q <= ST_ACQUIRE_REQ;
          end
        end
        ST_WR_X_ADDR:    if (periph.gnt) state_q <= ST_WR_W_ADDR;
        ST_WR_W_ADDR:    if (periph.gnt) state_q <= ST_WR_Z_ADDR;
        ST_WR_Z_ADDR:    if (periph.gnt) state_q <= ST_WR_MCFG0;
        ST_WR_MCFG0:     if (periph.gnt) state_q <= ST_WR_MCFG1;
        ST_WR_MCFG1:     if (periph.gnt) state_q <= ST_WR_MCFG2;
        ST_WR_MCFG2:     if (periph.gnt) state_q <= ST_WR_MCFG3;
        ST_WR_MCFG3:     if (periph.gnt) state_q <= ST_TRIGGER;
        ST_TRIGGER:      if (periph.gnt) state_q <= ST_WAIT_DONE;
        ST_WAIT_DONE: begin
          if (redmule_evt) begin
            jobs_done_q <= jobs_done_q + 32'd1;
            state_q     <= ST_ACQUIRE_REQ;
          end
        end
        default: state_q <= ST_SOFT_CLEAR;
      endcase
    end
  end

endmodule
