#include "json.hpp"

#include <charconv>
#include <cmath>
#include <fstream>
#include <sstream>

namespace neuron {

Json Json::array(Array items) {
    Json j;
    j.kind_ = Kind::Array;
    j.arr_ = std::make_shared<Array>(std::move(items));
    return j;
}

Json Json::object(Object members) {
    Json j;
    j.kind_ = Kind::Object;
    j.obj_ = std::make_shared<Object>(std::move(members));
    return j;
}

bool Json::is_integer() const {
    return kind_ == Kind::Number && std::isfinite(num_) && std::floor(num_) == num_ && std::fabs(num_) <= 9007199254740992.0;
}

// Copies share their array or object until one is changed.
void Json::unshare() {
    if (arr_ && arr_.use_count() > 1) arr_ = std::make_shared<Array>(*arr_);
    if (obj_ && obj_.use_count() > 1) obj_ = std::make_shared<Object>(*obj_);
}

static const Json::Array kNoItems;
static const Json::Object kNoMembers;

const Json::Array& Json::items() const { return arr_ ? *arr_ : kNoItems; }
Json::Array& Json::items() {
    if (kind_ != Kind::Array) throw std::logic_error("not an array");
    unshare();
    return *arr_;
}
const Json::Object& Json::members() const { return obj_ ? *obj_ : kNoMembers; }
Json::Object& Json::members() {
    if (kind_ != Kind::Object) throw std::logic_error("not an object");
    unshare();
    return *obj_;
}

const Json* Json::find(std::string_view name) const {
    if (kind_ != Kind::Object) return nullptr;
    for (const auto& [k, v] : *obj_)
        if (k == name) return &v;
    return nullptr;
}

Json& Json::set(std::string name, Json value) {
    auto& ms = members();
    for (auto& [k, v] : ms)
        if (k == name) return v = std::move(value);
    ms.emplace_back(std::move(name), std::move(value));
    return ms.back().second;
}

void Json::erase(std::string_view name) {
    auto& ms = members();
    for (auto it = ms.begin(); it != ms.end(); ++it)
        if (it->first == name) {
            ms.erase(it);
            return;
        }
}

void Json::push(Json value) { items().push_back(std::move(value)); }

bool operator==(const Json& a, const Json& b) {
    if (a.kind_ != b.kind_) return false;
    switch (a.kind_) {
        case Json::Kind::Null: return true;
        case Json::Kind::Bool: return a.bool_ == b.bool_;
        case Json::Kind::Number: return a.num_ == b.num_;
        case Json::Kind::String: return a.str_ == b.str_;
        case Json::Kind::Array: return a.items() == b.items();
        case Json::Kind::Object: {
            // Key order is irrelevant (CONFORMANCE 3.3); names are unique.
            const auto& x = a.members();
            const auto& y = b.members();
            if (x.size() != y.size()) return false;
            for (const auto& [k, v] : x) {
                const Json* w = b.find(k);
                if (!w || !(*w == v)) return false;
            }
            return true;
        }
    }
    return false;
}

std::string quote(std::string_view s) {
    std::string out = "\"";
    for (unsigned char c : s) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            case '\b': out += "\\b"; break;
            case '\f': out += "\\f"; break;
            default:
                if (c < 0x20) {
                    static const char* hex = "0123456789abcdef";
                    out += "\\u00";
                    out += hex[c >> 4];
                    out += hex[c & 15];
                } else {
                    out += static_cast<char>(c);
                }
        }
    }
    return out + "\"";
}

static void dump_to(const Json& j, std::string& out) {
    switch (j.kind()) {
        case Json::Kind::Null: out += "null"; break;
        case Json::Kind::Bool: out += j.as_bool() ? "true" : "false"; break;
        case Json::Kind::Number: {
            double d = j.as_number();
            char buf[64];
            if (j.is_integer()) {
                auto r = std::to_chars(buf, buf + sizeof buf, static_cast<int64_t>(d));
                out.append(buf, r.ptr);
            } else {
                auto r = std::to_chars(buf, buf + sizeof buf, d);  // shortest round trip
                out.append(buf, r.ptr);
            }
            break;
        }
        case Json::Kind::String: out += quote(j.as_string()); break;
        case Json::Kind::Array: {
            out += '[';
            bool first = true;
            for (const auto& v : j.items()) {
                if (!first) out += ',';
                first = false;
                dump_to(v, out);
            }
            out += ']';
            break;
        }
        case Json::Kind::Object: {
            out += '{';
            bool first = true;
            for (const auto& [k, v] : j.members()) {
                if (!first) out += ',';
                first = false;
                out += quote(k);
                out += ':';
                dump_to(v, out);
            }
            out += '}';
            break;
        }
    }
}

std::string Json::dump() const {
    std::string out;
    dump_to(*this, out);
    return out;
}

// ---- The parser -------------------------------------------------------------

namespace {

class Parser {
public:
    explicit Parser(std::string_view t) : t_(t) {}

    Json document() {
        ws();
        Json v = value(0);
        ws();
        if (i_ != t_.size()) fail("text after the JSON value");
        return v;
    }

private:
    std::string_view t_;
    size_t i_ = 0;

    [[noreturn]] void fail(const std::string& what) {
        size_t line = 1, col = 1;
        for (size_t k = 0; k < i_ && k < t_.size(); k++) {
            if (t_[k] == '\n') {
                line++;
                col = 1;
            } else {
                col++;
            }
        }
        throw ParseError(what, line, col);
    }

    void ws() {
        while (i_ < t_.size() && (t_[i_] == ' ' || t_[i_] == '\t' || t_[i_] == '\n' || t_[i_] == '\r')) i_++;
    }

    bool eat(std::string_view word) {
        if (t_.substr(i_, word.size()) == word) {
            i_ += word.size();
            return true;
        }
        return false;
    }

    Json value(int depth) {
        if (depth > 512) fail("nested too deep");
        if (i_ >= t_.size()) fail("unexpected end of the text");
        char c = t_[i_];
        if (c == '{') return object(depth);
        if (c == '[') return array(depth);
        if (c == '"') return Json(string());
        if (c == '-' || (c >= '0' && c <= '9')) return number();
        if (eat("true")) return Json(true);
        if (eat("false")) return Json(false);
        if (eat("null")) return Json(nullptr);
        fail(std::string("unexpected character '") + c + "'");
    }

    Json object(int depth) {
        i_++;  // {
        Json obj = Json::object();
        ws();
        if (i_ < t_.size() && t_[i_] == '}') {
            i_++;
            return obj;
        }
        for (;;) {
            ws();
            if (i_ >= t_.size() || t_[i_] != '"') fail("expected a name in quotes");
            size_t at = i_;
            std::string name = string();
            if (obj.find(name)) {
                i_ = at;
                fail("the name \"" + name + "\" appears twice in one object");
            }
            ws();
            if (i_ >= t_.size() || t_[i_] != ':') fail("expected ':'");
            i_++;
            ws();
            Json v = value(depth + 1);
            obj.members().emplace_back(std::move(name), std::move(v));
            ws();
            if (i_ < t_.size() && t_[i_] == ',') {
                i_++;
                continue;
            }
            if (i_ < t_.size() && t_[i_] == '}') {
                i_++;
                return obj;
            }
            fail("expected ',' or '}'");
        }
    }

    Json array(int depth) {
        i_++;  // [
        Json arr = Json::array();
        ws();
        if (i_ < t_.size() && t_[i_] == ']') {
            i_++;
            return arr;
        }
        for (;;) {
            ws();
            arr.items().push_back(value(depth + 1));
            ws();
            if (i_ < t_.size() && t_[i_] == ',') {
                i_++;
                continue;
            }
            if (i_ < t_.size() && t_[i_] == ']') {
                i_++;
                return arr;
            }
            fail("expected ',' or ']'");
        }
    }

    Json number() {
        size_t start = i_;
        if (t_[i_] == '-') i_++;
        if (i_ >= t_.size() || !isdigit(t_[i_])) fail("a number needs a digit");
        if (t_[i_] == '0') {
            i_++;
            if (i_ < t_.size() && isdigit(t_[i_])) fail("a number may not start with 0");
        } else {
            while (i_ < t_.size() && isdigit(t_[i_])) i_++;
        }
        if (i_ < t_.size() && t_[i_] == '.') {
            i_++;
            if (i_ >= t_.size() || !isdigit(t_[i_])) fail("a digit must follow '.'");
            while (i_ < t_.size() && isdigit(t_[i_])) i_++;
        }
        if (i_ < t_.size() && (t_[i_] == 'e' || t_[i_] == 'E')) {
            i_++;
            if (i_ < t_.size() && (t_[i_] == '+' || t_[i_] == '-')) i_++;
            if (i_ >= t_.size() || !isdigit(t_[i_])) fail("a digit must follow the exponent");
            while (i_ < t_.size() && isdigit(t_[i_])) i_++;
        }
        double d = 0;
        auto r = std::from_chars(t_.data() + start, t_.data() + i_, d);
        if (r.ec == std::errc::result_out_of_range) d = (t_[start] == '-') ? -HUGE_VAL : HUGE_VAL;
        else if (r.ec != std::errc()) fail("not a number");
        return Json(d);
    }

    static bool isdigit(char c) { return c >= '0' && c <= '9'; }

    unsigned hex4() {
        if (i_ + 4 > t_.size()) fail("a \\u escape needs four hex digits");
        unsigned v = 0;
        for (int k = 0; k < 4; k++) {
            char c = t_[i_++];
            v <<= 4;
            if (c >= '0' && c <= '9') v |= c - '0';
            else if (c >= 'a' && c <= 'f') v |= c - 'a' + 10;
            else if (c >= 'A' && c <= 'F') v |= c - 'A' + 10;
            else fail("a \\u escape needs four hex digits");
        }
        return v;
    }

    static void utf8(std::string& out, unsigned cp) {
        if (cp < 0x80) {
            out += static_cast<char>(cp);
        } else if (cp < 0x800) {
            out += static_cast<char>(0xC0 | (cp >> 6));
            out += static_cast<char>(0x80 | (cp & 0x3F));
        } else if (cp < 0x10000) {
            out += static_cast<char>(0xE0 | (cp >> 12));
            out += static_cast<char>(0x80 | ((cp >> 6) & 0x3F));
            out += static_cast<char>(0x80 | (cp & 0x3F));
        } else {
            out += static_cast<char>(0xF0 | (cp >> 18));
            out += static_cast<char>(0x80 | ((cp >> 12) & 0x3F));
            out += static_cast<char>(0x80 | ((cp >> 6) & 0x3F));
            out += static_cast<char>(0x80 | (cp & 0x3F));
        }
    }

    // One UTF-8 sequence, checked: no overlong forms, no surrogates, at most U+10FFFF.
    void raw_utf8(std::string& out) {
        auto b = static_cast<unsigned char>(t_[i_]);
        int n = b >= 0xF0 ? 3 : b >= 0xE0 ? 2 : b >= 0xC0 ? 1 : -1;
        if (n < 0 || b > 0xF4 || b == 0xC0 || b == 0xC1) fail("not UTF-8");
        if (i_ + n >= t_.size()) fail("not UTF-8");
        unsigned cp = b & (0x3F >> n);
        for (int k = 1; k <= n; k++) {
            auto c = static_cast<unsigned char>(t_[i_ + k]);
            if ((c & 0xC0) != 0x80) fail("not UTF-8");
            cp = (cp << 6) | (c & 0x3F);
        }
        if ((n == 2 && cp < 0x800) || (n == 3 && cp < 0x10000) || cp > 0x10FFFF || (cp >= 0xD800 && cp <= 0xDFFF))
            fail("not UTF-8");
        out.append(t_.substr(i_, n + 1));
        i_ += n + 1;
    }

    std::string string() {
        i_++;  // "
        std::string out;
        for (;;) {
            if (i_ >= t_.size()) fail("a string is not closed");
            auto c = static_cast<unsigned char>(t_[i_]);
            if (c == '"') {
                i_++;
                return out;
            }
            if (c < 0x20) fail("a control character inside a string");
            if (c == '\\') {
                i_++;
                if (i_ >= t_.size()) fail("a string is not closed");
                char e = t_[i_++];
                switch (e) {
                    case '"': out += '"'; break;
                    case '\\': out += '\\'; break;
                    case '/': out += '/'; break;
                    case 'b': out += '\b'; break;
                    case 'f': out += '\f'; break;
                    case 'n': out += '\n'; break;
                    case 'r': out += '\r'; break;
                    case 't': out += '\t'; break;
                    case 'u': {
                        unsigned cp = hex4();
                        if (cp >= 0xD800 && cp <= 0xDBFF) {
                            if (!(eat("\\u"))) fail("a lone surrogate");
                            unsigned lo = hex4();
                            if (lo < 0xDC00 || lo > 0xDFFF) fail("a lone surrogate");
                            cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                        } else if (cp >= 0xDC00 && cp <= 0xDFFF) {
                            fail("a lone surrogate");
                        }
                        utf8(out, cp);
                        break;
                    }
                    default: i_--; fail("an unknown escape");
                }
                continue;
            }
            if (c < 0x80) {
                out += static_cast<char>(c);
                i_++;
            } else {
                raw_utf8(out);
            }
        }
    }
};

}  // namespace

Json parse(std::string_view text) { return Parser(text).document(); }

Json parse_file(const std::string& path) {
    std::ifstream in(path, std::ios::binary);
    if (!in) throw std::runtime_error(path + ": cannot be read");
    std::stringstream ss;
    ss << in.rdbuf();
    try {
        return parse(ss.str());
    } catch (const ParseError& e) {
        throw ParseError(path + ":" + std::to_string(e.line) + ":" + std::to_string(e.column) + ": " + e.what(), e.line, e.column);
    }
}

}  // namespace neuron
