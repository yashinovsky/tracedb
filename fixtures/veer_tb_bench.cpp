#include <cstdlib>
#include <cstring>
#include <iostream>
#include <string>
#include "Vtb_top.h"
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
  vluint64_t max_cycles = 100000;
  std::string out_path =
#ifdef TRACE_FST
      "sim.fst";
#else
      "sim.vcd";
#endif

  for (int i = 1; i < argc; ++i) {
    if (std::strcmp(argv[i], "--cycles") == 0 && i + 1 < argc) {
      max_cycles = std::strtoull(argv[++i], nullptr, 10);
    } else if (std::strcmp(argv[i], "--out") == 0 && i + 1 < argc) {
      out_path = argv[++i];
    }
  }

  Verilated::commandArgs(argc, argv);
  Vtb_top* tb = new Vtb_top;

  Verilated::traceEverOn(true);
#ifdef TRACE_FST
  VerilatedFstC* tfp = new VerilatedFstC;
#else
  VerilatedVcdC* tfp = new VerilatedVcdC;
#endif
  tb->trace(tfp, 24);
  tfp->open(out_path.c_str());

  vluint64_t max_half_cycles = max_cycles * 2;
  vluint64_t half_cycle = 0;
  while (!Verilated::gotFinish() && half_cycle < max_half_cycles) {
    tfp->dump(main_time);
    main_time += 5;
    tb->core_clk = !tb->core_clk;
    tb->eval();
    ++half_cycle;
  }

  tfp->close();
  delete tfp;
  delete tb;
  std::cout << "VeeR EH1 finished after " << (half_cycle / 2)
            << " cycles -> " << out_path << std::endl;
  return 0;
}
