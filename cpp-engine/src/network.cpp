#include "network.hpp"

#include <algorithm>
#include <functional>
#include <map>
#include <regex>
#include <set>

namespace neuron {

std::optional<size_t> Network::index(const std::string& id) const {
    for (size_t i = 0; i < neurons.size(); i++)
        if (neurons[i].id == id) return i;
    return std::nullopt;
}

namespace {

// The highest minor this engine reads (SPEC 2.1.1): 1.1. The number 0 names no minor.
struct Version {
    int major = 0, minor = 0;
    bool any = false;  // the number 0: every field the engine knows
    bool allows(int need_major, int need_minor) const {
        if (any) return true;
        // "1.0" has exactly the fields of "0.17".
        int have = major == 1 ? 17 + minor : minor;
        int need = need_major == 1 ? 17 + need_minor : need_minor;
        return have >= need;
    }
    std::string text() const { return std::to_string(major) + "." + std::to_string(minor); }
};

Version read_version(const Json* v) {
    if (!v) throw Invalid("version is required");
    if (v->is_number()) {
        if (v->as_number() == 0) return Version{0, 0, true};
        throw Invalid("version: a number must be 0");
    }
    if (!v->is_string()) throw Invalid("version must be 0 or a string \"1.N\"");
    static const std::regex shape(R"(^(0|1)\.(0|[1-9][0-9]*)$)");
    std::smatch m;
    const std::string& s = v->as_string();
    if (!std::regex_match(s, m, shape)) throw Invalid("version \"" + s + "\" is not \"1.N\" or \"0.N\"");
    Version r{std::stoi(m[1]), std::stoi(m[2]), false};
    if (r.major == 0 && r.minor > 17) throw Invalid("version \"" + s + "\" does not exist: \"0.17\" is followed by \"1.0\"");
    if (r.major == 1 && r.minor > 1) throw Invalid("this engine reads up to version \"1.1\"; the file says \"" + s + "\"");
    return r;
}

void need_minor(const Version& v, int major, int minor, const std::string& field) {
    if (!v.allows(major, minor))
        throw Invalid(field + " needs version \"" + std::to_string(major) + "." + std::to_string(minor) + "\" or later; the file says \"" +
                      v.text() + "\"");
}

bool is_id(const Json& j) {
    static const std::regex id(R"(^[A-Za-z][A-Za-z0-9_-]{0,63}$)");
    return j.is_string() && std::regex_match(j.as_string(), id);
}

// A literal (SPEC 2): the schema catches ${...} and {{...}}.
bool is_literal(const Json& j) {
    if (!j.is_string()) return false;
    const std::string& s = j.as_string();
    return s.find("${") == std::string::npos && s.find("{{") == std::string::npos;
}

int64_t int_in(const Json& j, const std::string& what, int64_t lo, int64_t hi) {
    if (!j.is_integer() || j.as_number() < static_cast<double>(lo) || j.as_number() > static_cast<double>(hi))
        throw Invalid(what + " must be an integer from " + std::to_string(lo) + " to " + std::to_string(hi));
    return j.as_int();
}

void check_at(const Json& at, const std::string& where) {
    if (!at.is_array() || at.items().size() != 3) throw Invalid(where + ": at must be three numbers");
    for (const auto& n : at.items())
        if (!n.is_number() || n.as_number() < -1000000 || n.as_number() > 1000000)
            throw Invalid(where + ": at must be three numbers from -1000000 to 1000000");
}

// Fields the schema knows that this engine does not run yet.
const std::set<std::string> kLaterKinds = {"http", "human", "network", "neuron"};
const std::set<std::string> kLaterOptions = {"maxInflight", "cost", "claims", "effect", "each", "gather", "count", "may", "retry", "args"};

Neuron read_neuron(const Json& n, const Version& version, size_t at) {
    std::string where = "neurons[" + std::to_string(at) + "]";
    if (!n.is_object()) throw Invalid(where + " must be an object");
    const Json* id = n.find("id");
    if (!id || !is_id(*id)) throw Invalid(where + ": id must match ^[A-Za-z][A-Za-z0-9_-]{0,63}$");
    Neuron out;
    out.id = id->as_string();
    where = "neuron " + out.id;

    int kinds = 0;
    for (const auto& [k, v] : n.members()) {
        (void)v;
        if (k == "source" || k == "run" || k == "serve" || kLaterKinds.count(k)) kinds++;
    }
    if (kinds != 1) throw Invalid(where + " must have exactly one kind field");
    for (const auto& k : kLaterKinds)
        if (n.has(k)) throw Unsupported("the kind " + k);

    if (n.has("source")) {
        for (const auto& [k, v] : n.members()) {
            if (k == "id") continue;
            if (k == "description") {
                if (!v.is_string()) throw Invalid(where + ": description must be a string");
            } else if (k == "at") {
                need_minor(version, 0, 3, "at");
                check_at(v, where);
            } else if (k == "source") {
                if (!(v.is_bool() && v.as_bool())) throw Invalid(where + ": source must be true");
            } else {
                throw Invalid(where + ": a source has no " + k);
            }
        }
        out.kind = Kind::Source;
        return out;
    }

    out.kind = n.has("serve") ? Kind::Serve : Kind::Run;
    const std::string kind = out.kind == Kind::Serve ? "serve" : "run";
    for (const auto& [k, v] : n.members()) {
        if (k == "id") continue;
        if (kLaterOptions.count(k)) throw Unsupported("the option " + k);
        if (k == "description") {
            if (!v.is_string()) throw Invalid(where + ": description must be a string");
        } else if (k == "at") {
            need_minor(version, 0, 3, "at");
            check_at(v, where);
        } else if (k == kind) {
            if (!v.is_array() || v.items().empty()) throw Invalid(where + ": " + kind + " must be a non-empty array of strings");
            for (const auto& a : v.items()) {
                if (!is_literal(a)) throw Invalid(where + ": " + kind + " must hold literal strings");
                out.command.push_back(a.as_string());
            }
        } else if (k == "threshold") {
            out.threshold = int_in(v, where + ": threshold", 1, INT64_MAX >> 11);
        } else if (k == "within") {
            out.within = int_in(v, where + ": within", 1, 604800000);
        } else if (k == "maxHops") {
            out.max_hops = int_in(v, where + ": maxHops", 0, INT64_MAX >> 11);
        } else if (k == "timeout") {
            // SPEC 2.4: a day on run; a week on serve with silence, an hour without (checked below).
            out.timeout = int_in(v, where + ": timeout", 1, out.kind == Kind::Serve ? 604800000 : 86400000);
        } else if (k == "silence") {
            if (out.kind != Kind::Serve) throw Invalid(where + ": silence is an option of serve neurons only");
            need_minor(version, 0, 16, "silence");
            out.silence = int_in(v, where + ": silence", 1, 3600000);
        } else if (k == "env") {
            static const std::regex name(R"(^[A-Za-z_][A-Za-z0-9_]*$)");
            if (!v.is_array()) throw Invalid(where + ": env must be an array of names");
            std::set<std::string> seen;
            for (const auto& e : v.items()) {
                if (!e.is_string() || !std::regex_match(e.as_string(), name)) throw Invalid(where + ": env must hold variable names");
                if (!seen.insert(e.as_string()).second) throw Invalid(where + ": env names " + e.as_string() + " twice");
            }
            // The settings file (SPEC 2.4) is read only by an engine that starts programs.
        } else if (k == "cwd") {
            if (!is_literal(v)) throw Invalid(where + ": cwd must be a literal string");
        } else {
            throw Invalid(where + ": a " + kind + " neuron has no " + k);
        }
    }
    if (n.has("within") && !n.has("threshold")) throw Invalid(where + ": within needs threshold");
    if (out.kind == Kind::Serve && !out.silence && out.timeout > 3600000)
        throw Invalid(where + ": a serve neuron's timeout is at most 3600000 without silence");
    return out;
}

// Unsupported features are found before any rule is checked, so that a file this engine
// cannot run is never refused for a reason that only looks right.
void scan_unsupported(const Json& file) {
    for (const char* k : {"entry", "exit", "budget", "ground"})
        if (file.has(k)) throw Unsupported(std::string("the field ") + k);
    if (const Json* ns = file.find("neurons"); ns && ns->is_array())
        for (const auto& n : ns->items()) {
            for (const auto& k : kLaterKinds)
                if (n.has(k)) throw Unsupported("the kind " + k);
            for (const auto& k : kLaterOptions)
                if (n.has(k)) throw Unsupported("the option " + k);
        }
    if (const Json* ls = file.find("links"); ls && ls->is_array())
        for (const auto& l : ls->items())
            if (l.has("group")) throw Unsupported("a link's group");
}

}  // namespace

Network check_network(const Json& file) {
    if (!file.is_object()) throw Invalid("a network file is one JSON object");
    scan_unsupported(file);
    Version version = read_version(file.find("version"));
    for (const auto& [k, v] : file.members()) {
        (void)v;
        if (k == "entry" || k == "exit" || k == "budget" || k == "ground") throw Unsupported("the field " + k);
        if (k != "$schema" && k != "version" && k != "name" && k != "description" && k != "neurons" && k != "links")
            throw Invalid("unknown field " + k);
    }
    Network net;
    if (const Json* s = file.find("$schema"); s && !s->is_string()) throw Invalid("$schema must be a string");
    if (const Json* n = file.find("name")) {
        // 1 to 64 characters, not bytes: count what is not a UTF-8 continuation byte.
        size_t chars = n->is_string() ? std::count_if(n->as_string().begin(), n->as_string().end(), [](char c) { return (c & 0xC0) != 0x80; }) : 0;
        if (!n->is_string() || chars < 1 || chars > 64) throw Invalid("name must be a string of 1 to 64 characters");
        net.name = n->as_string();
    }
    if (const Json* d = file.find("description"); d && !d->is_string()) throw Invalid("description must be a string");

    const Json* neurons = file.find("neurons");
    if (!neurons || !neurons->is_array() || neurons->items().empty()) throw Invalid("neurons must be an array of at least one neuron");
    for (size_t i = 0; i < neurons->items().size(); i++) {
        Neuron n = read_neuron(neurons->items()[i], version, i);
        if (net.index(n.id)) throw Invalid("the id " + n.id + " is used twice");
        net.neurons.push_back(std::move(n));
    }

    std::set<std::pair<size_t, size_t>> seen;
    if (const Json* links = file.find("links")) {
        if (!links->is_array()) throw Invalid("links must be an array");
        for (size_t i = 0; i < links->items().size(); i++) {
            const Json& l = links->items()[i];
            std::string where = "links[" + std::to_string(i) + "]";
            if (!l.is_object()) throw Invalid(where + " must be an object");
            for (const auto& [k, v] : l.members()) {
                if (k == "group") throw Unsupported("a link's group");
                if (k == "label") {
                    need_minor(version, 0, 12, "label");
                    if (!v.is_string() || v.as_string().empty()) throw Invalid(where + ": label must be a string of at least one character");
                } else if (k != "from" && k != "to") {
                    throw Invalid(where + ": a link has no " + k);
                }
            }
            const Json* from = l.find("from");
            const Json* to = l.find("to");
            if (!from || !to || !is_id(*from) || !is_id(*to)) throw Invalid(where + " needs from and to, each an id");
            auto f = net.index(from->as_string());
            auto t = net.index(to->as_string());
            if (!f) throw Invalid(where + ": no neuron " + from->as_string());
            if (!t) throw Invalid(where + ": no neuron " + to->as_string());
            if (net.neurons[*t].kind == Kind::Source) throw Invalid(where + ": a link into the source " + to->as_string());
            if (!seen.insert({*f, *t}).second) throw Invalid(where + ": the link " + from->as_string() + " -> " + to->as_string() + " is there twice");
            net.neurons[*f].out.push_back(*t);
        }
    }

    // A cycle in which no neuron has maxHops (SPEC 2.7): a cycle survives the removal of every
    // neuron that has one.
    size_t n = net.neurons.size();
    std::vector<int> state(n, 0);  // 0 unseen, 1 on the path, 2 done
    std::function<bool(size_t)> cyclic = [&](size_t u) {
        state[u] = 1;
        for (size_t v : net.neurons[u].out) {
            if (net.neurons[v].max_hops) continue;
            if (state[v] == 1) return true;
            if (state[v] == 0 && cyclic(v)) return true;
        }
        state[u] = 2;
        return false;
    };
    for (size_t u = 0; u < n; u++)
        if (!net.neurons[u].max_hops && state[u] == 0 && cyclic(u)) throw Invalid("a cycle in which no neuron has maxHops");
    return net;
}

Network load_network(const std::string& path) {
    Json file;
    try {
        file = parse_file(path);
    } catch (const ParseError& e) {
        throw Invalid(e.what());
    }
    return check_network(file);
}

}  // namespace neuron
