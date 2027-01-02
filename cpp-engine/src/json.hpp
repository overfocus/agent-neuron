// JSON as SPEC section 2 reads it: RFC 8259, strictly. A repeated name in an
// object is not JSON (SPEC 2), so the parser refuses one; objects keep the
// order their members were written in, which is the order a writer prints.
#pragma once

#include <cstdint>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace neuron {

class Json {
public:
    enum class Kind { Null, Bool, Number, String, Array, Object };
    using Array = std::vector<Json>;
    using Member = std::pair<std::string, Json>;
    using Object = std::vector<Member>;

    Json() = default;
    Json(std::nullptr_t) {}
    Json(bool b) : kind_(Kind::Bool), bool_(b) {}
    Json(int v) : kind_(Kind::Number), num_(v) {}
    Json(int64_t v) : kind_(Kind::Number), num_(static_cast<double>(v)) {}
    Json(double v) : kind_(Kind::Number), num_(v) {}
    Json(const char* s) : kind_(Kind::String), str_(s) {}
    Json(std::string s) : kind_(Kind::String), str_(std::move(s)) {}
    Json(std::string_view s) : kind_(Kind::String), str_(s) {}

    static Json array(Array items = {});
    static Json object(Object members = {});

    Kind kind() const { return kind_; }
    bool is_null() const { return kind_ == Kind::Null; }
    bool is_bool() const { return kind_ == Kind::Bool; }
    bool is_number() const { return kind_ == Kind::Number; }
    bool is_string() const { return kind_ == Kind::String; }
    bool is_array() const { return kind_ == Kind::Array; }
    bool is_object() const { return kind_ == Kind::Object; }
    // A number with no fractional part that a double holds exactly (|n| <= 2^53).
    bool is_integer() const;

    bool as_bool() const { return bool_; }
    double as_number() const { return num_; }
    int64_t as_int() const { return static_cast<int64_t>(num_); }
    const std::string& as_string() const { return str_; }
    const Array& items() const;
    Array& items();
    const Object& members() const;
    Object& members();

    // Object access. find() is null when the name is absent.
    const Json* find(std::string_view name) const;
    bool has(std::string_view name) const { return find(name) != nullptr; }
    // Sets a member, replacing one of that name or appending at the end.
    Json& set(std::string name, Json value);
    void erase(std::string_view name);
    void push(Json value);

    // Compact serialisation, members in their order.
    std::string dump() const;

    friend bool operator==(const Json& a, const Json& b);

private:
    Kind kind_ = Kind::Null;
    bool bool_ = false;
    double num_ = 0;
    std::string str_;
    std::shared_ptr<Array> arr_;
    std::shared_ptr<Object> obj_;
    void unshare();
};

struct ParseError : std::runtime_error {
    size_t line, column;
    ParseError(const std::string& what, size_t line, size_t column)
        : std::runtime_error(what), line(line), column(column) {}
};

// Parses exactly one JSON value, whitespace around allowed. Throws ParseError.
Json parse(std::string_view text);
// Parses a file; throws ParseError (with the path in the message) or std::runtime_error.
Json parse_file(const std::string& path);

std::string quote(std::string_view s);

}  // namespace neuron
