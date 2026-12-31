#pragma once

#include <optional>
#include <string>

namespace neuron {

// `<engine> conform <dir> [--only <text>]` (CONFORMANCE 8). Returns the exit status.
int conform(const std::string& root, const std::optional<std::string>& only);

}  // namespace neuron
