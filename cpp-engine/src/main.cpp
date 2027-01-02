// neuron-engine-cpp: a second engine for the agent-neuron specification, written from
// docs/SPEC.md and docs/CONFORMANCE.md, and built with FTLC (or any C++23 compiler).
#include "conform.hpp"
#include "network.hpp"

#include <iostream>
#include <optional>
#include <string>
#include <vector>

#ifndef NEURON_ENGINE_VERSION
#define NEURON_ENGINE_VERSION "0.0.0"
#endif

namespace {

int usage() {
    std::cerr << "usage: neuron-engine-cpp conform <dir> [--only <text>] [--allow-unsupported]\n"
                 "       neuron-engine-cpp check <file>\n"
                 "       neuron-engine-cpp --version\n";
    return 2;
}

}  // namespace

int main(int argc, char** argv) {
    std::vector<std::string> args(argv + 1, argv + argc);
    if (args.empty()) return usage();
    if (args[0] == "--version") {
        std::cout << "neuron-engine-cpp " << NEURON_ENGINE_VERSION << "\n";
        return 0;
    }
    if (args[0] == "conform") {
        if (args.size() < 2) return usage();
        std::optional<std::string> only;
        bool allow_unsupported = false;
        for (size_t i = 2; i < args.size(); i++) {
            if (args[i] == "--only" && i + 1 < args.size() && !only) {
                only = args[++i];
            } else if (args[i] == "--allow-unsupported" && !allow_unsupported) {
                allow_unsupported = true;
            } else {
                return usage();
            }
        }
        return neuron::conform(args[1], only, allow_unsupported);
    }
    if (args[0] == "check") {
        if (args.size() != 2) return usage();
        try {
            neuron::load_network(args[1]);
            std::cout << args[1] << ": ok\n";
            return 0;
        } catch (const neuron::Unsupported& e) {
            std::cerr << args[1] << ": " << e.what() << "\n";
            return 1;
        } catch (const std::exception& e) {
            std::cerr << args[1] << ": error: " << e.what() << "\n";
            return 1;
        }
    }
    return usage();
}
