#include <cstdlib>
#include <cstring>
#include <iostream>
#include <string>
#include "Vredmule_bench_tb.h"
#include "verilated.h"
#ifdef TRACE_FST
#include "verilated_fst_c.h"
#else
#include "verilated_vcd_c.h"
#endif

vluint64_t main_time = 0;

double sc_time_stamp() {
  return static_cast<double>(main_time);
}

int main(int argc, char** argv) {
  vluint64_t max_cycles = 50000;
  std::string out_path =
#ifdef TRACE_FST
      "redmule.fst";
#else
      "redmule.vcd";
#endif

  for (int i = 1; i < argc; ++i) {
    if (std::strcmp(argv[i], "--cycles") == 0 && i + 1 < argc) {
      max_cycles = std::strtoull(argv[++i], nullptr, 10);
    } else if (std::strcmp(argv[i], "--out") == 0 && i + 1 < argc) {
      out_path = argv[++i];
    }
  }

  Verilated::commandArgs(argc, argv);
  Vredmule_bench_tb* tb = new Vredmule_bench_tb;

  Verilated::traceEverOn(true);
#ifdef TRACE_FST
  VerilatedFstC* tfp = new VerilatedFstC;
#else
  VerilatedVcdC* tfp = new VerilatedVcdC;
#endif
  tb->trace(tfp, 24);
  tfp->open(out_path.c_str());

  tb->clk_i = 0;
  tb->rst_ni = 0;
  tb->eval();

  vluint64_t max_half_cycles = max_cycles * 2;
  for (vluint64_t hc = 0; hc < max_half_cycles; ++hc) {
    if (hc == 20) tb->rst_ni = 1;
    tfp->dump(main_time);
    main_time += 5;
    tb->clk_i = !tb->clk_i;
    tb->eval();
  }

  uint32_t jobs_done = tb->jobs_done_o;
  uint8_t busy = tb->busy_o;
  tfp->close();
  delete tfp;
  delete tb;
  std::cout << "RedMulE finished after " << max_cycles
            << " cycles (jobs_done=" << jobs_done
            << ", busy=" << static_cast<int>(busy)
            << ") -> " << out_path << std::endl;
  return 0;
}
