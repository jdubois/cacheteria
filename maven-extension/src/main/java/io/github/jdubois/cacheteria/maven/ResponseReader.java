package io.github.jdubois.cacheteria.maven;

import java.io.IOException;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/** The engine sends a flat object containing strings, string arrays, booleans and unsigned integers. */
final class ResponseReader {
    private final Map<String, Object> fields = new HashMap<>();
    private final String json;
    private int pos;

    ResponseReader(String json) throws IOException {
        this.json = json;
        require('{');
        do {
            String name = string();
            require(':');
            if (fields.put(name, value()) != null) {
                throw invalid();
            }
        } while (consume(','));
        require('}');
        whitespace();
        if (pos != json.length()) {
            throw invalid();
        }
        if (fields.containsKey("error")) {
            throw new IOException("cacheteria: " + take("error", String.class));
        }
    }

    <T> T take(String name, Class<T> type) throws IOException {
        Object value = fields.remove(name);
        if (!type.isInstance(value)) {
            throw new IOException("invalid or missing engine response field: " + name);
        }
        return type.cast(value);
    }

    int count(String name) throws IOException {
        long value = take(name, Long.class);
        if (value > Integer.MAX_VALUE) {
            throw invalid();
        }

        return (int) value;
    }

    long optionalTiming() throws IOException {
        return fields.containsKey("execution_ns") ? take("execution_ns", Long.class) : 0;
    }

    List<String> fingerprints() throws IOException {
        if (!fields.containsKey("fingerprints")) {
            return List.of();
        }
        List<String> values = List.of(take("fingerprints", String[].class));
        if (values.size() % 2 != 0) {
            throw invalid();
        }
        return values;
    }

    void finish() throws IOException {
        if (!fields.isEmpty()) {
            throw new IOException("unexpected engine response fields; check Cacheteria engine/extension versions");
        }
    }

    private Object value() throws IOException {
        if (consume('[')) {
            List<String> values = new ArrayList<>();
            if (!consume(']')) {
                do {
                    values.add(string());
                } while (consume(','));
                require(']');
            }
            return values.toArray(String[]::new);
        }
        if (json.startsWith("\"", pos)) {
            return string();
        }
        if (json.startsWith("true", pos)) {
            pos += 4;
            return true;
        }
        if (json.startsWith("false", pos)) {
            pos += 5;
            return false;
        }
        int start = pos;
        while (pos < json.length() && json.charAt(pos) >= '0' && json.charAt(pos) <= '9') {
            pos++;
        }
        if (pos == start || (pos > start + 1 && json.charAt(start) == '0')) {
            throw invalid();
        }
        try {
            return Long.parseLong(json, start, pos, 10);
        } catch (NumberFormatException e) {
            throw new IOException("invalid engine response number", e);
        }
    }

    private String string() throws IOException {
        require('"');
        StringBuilder out = new StringBuilder();
        while (pos < json.length()) {
            char c = json.charAt(pos++);
            if (c == '"') {
                return out.toString();
            }
            if (c < 0x20) {
                throw invalid();
            }
            if (c != '\\') {
                out.append(c);
                continue;
            }
            if (pos == json.length()) {
                throw invalid();
            }
            char escape = json.charAt(pos++);
            switch (escape) {
                case '"', '\\', '/' -> out.append(escape);
                case 'b' -> out.append('\b');
                case 'f' -> out.append('\f');
                case 'n' -> out.append('\n');
                case 'r' -> out.append('\r');
                case 't' -> out.append('\t');
                case 'u' -> {
                    int code = 0;
                    for (int i = 0; i < 4; i++) {
                        int digit = pos < json.length() ? Character.digit(json.charAt(pos++), 16) : -1;
                        if (digit < 0) {
                            throw invalid();
                        }
                        code = code * 16 + digit;
                    }
                    out.append((char) code);
                }
                default -> throw invalid();
            }
        }
        throw invalid();
    }

    private void whitespace() {
        while (pos < json.length() && " \t\r\n".indexOf(json.charAt(pos)) >= 0) {
            pos++;
        }
    }

    private boolean consume(char expected) {
        whitespace();
        if (pos == json.length() || json.charAt(pos) != expected) {
            return false;
        }
        pos++;
        return true;
    }

    private void require(char expected) throws IOException {
        if (!consume(expected)) {
            throw invalid();
        }
    }

    private IOException invalid() {
        return new IOException("invalid engine response at offset " + pos);
    }
}
