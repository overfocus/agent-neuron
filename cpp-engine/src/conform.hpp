#pragma once

#include <optional>
#include <string>

namespace neuron {

// `<engine> conform <dir> [--only <text>] [--allow-unsupported]` (CONFORMANCE 8). Returns the
// exit status. With `allow_unsupported`, a failure for a feature the engine does not run yet does
// not fail the run, and every other failure does (decision 0053, CI).
int conform(const std::string& root, const std::optional<std::string>& only, bool allow_unsupported = false);

}  // namespace neuron
