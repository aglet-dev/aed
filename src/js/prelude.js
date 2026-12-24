(function (native) {
  "use strict";
  const kind = (value) => (value === null ? "null" : Array.isArray(value) ? "an array" : typeof value);
  const string = (value, what) => {
    if (typeof value !== "string") throw new TypeError(`${what} has to be a string, not ${kind(value)}`);
    return value;
  };
  const wholeLines = (text) => (text === "" || text.endsWith("\n") ? text : text + "\n");
  const everywhere = (pattern) =>
    pattern.global ? new RegExp(pattern.source, pattern.flags) : new RegExp(pattern.source, pattern.flags + "g");

  // Where a text or pattern is: [start, end] of each match, without overlaps.
  function places(text, what) {
    const found = [];
    if (what instanceof RegExp) {
      for (const match of text.matchAll(everywhere(what))) found.push([match.index, match.index + match[0].length]);
      return found;
    }
    string(what, "the text to find");
    if (what === "") throw new TypeError("the text to find is empty");
    for (let at = text.indexOf(what); at >= 0; at = text.indexOf(what, at + what.length)) {
      found.push([at, at + what.length]);
    }
    return found;
  }

  function lineOf(text, at) {
    let line = 1;
    for (let next = text.indexOf("\n"); next >= 0 && next < at; next = text.indexOf("\n", next + 1)) line++;
    return line;
  }

  // The places, if there are as many as expected.
  function expect(path, text, what, count) {
    count ??= what instanceof RegExp && what.global ? "all" : 1;
    if (count !== "all" && count !== "any" && !(Number.isInteger(count) && count > 0)) {
      throw new TypeError(`the count is a number, "all" or "any", not ${JSON.stringify(count)}`);
    }
    const found = places(text, what);
    if (found.length === 0 && count !== "any") {
      native.notFound(path, text, String(what), what instanceof RegExp);
    }
    if (typeof count === "number" && found.length !== count) {
      const lines = found.slice(0, 5).map(([start]) => lineOf(text, start)).join(", ");
      const more = found.length > 5 ? ` and ${found.length - 5} more` : "";
      native.wrongCount(path, `found ${found.length} times, not ${count}: lines ${lines}${more}`);
    }
    return found;
  }

  const keys = (path) => {
    if (Array.isArray(path)) return path.map(String);
    string(path, "the path");
    if (!path.startsWith("/")) throw new TypeError(`a path looks like "/a/b" or ["a", "b"], not "${path}"`);
    return path.slice(1).split("/").map((key) => key.replaceAll("~1", "/").replaceAll("~0", "~"));
  };

  class File {
    #path;
    constructor(path) {
      this.#path = path;
    }
    get path() {
      return this.#path;
    }
    get exists() {
      return native.exists(this.#path);
    }
    get text() {
      return native.read(this.#path);
    }
    set text(text) {
      native.write(this.#path, string(text, "the text"));
    }
    toString() {
      return this.#path;
    }
    toJSON() {
      return this.#path;
    }
    has(what) {
      return this.count(what) > 0;
    }
    count(what) {
      return places(this.text, what).length;
    }
    replace(old, now, count) {
      if (typeof now !== "function") string(now, "the new text");
      const text = this.text;
      const found = expect(this.#path, text, old, count);
      if (old instanceof RegExp) {
        this.text = text.replace(everywhere(old), now);
      } else {
        // No `$` in the new text is special.
        this.text = text.replaceAll(old, typeof now === "function" ? now : () => now);
      }
      return found.length;
    }
    #insert(anchor, now, count, isAfter) {
      string(now, "the new text");
      const text = this.text;
      const found = expect(this.#path, text, anchor, count);
      let out = "";
      let at = 0;
      for (const [start, end] of found) {
        let place;
        if (isAfter) {
          const next = text.indexOf("\n", Math.max(start, end - 1));
          place = next < 0 ? text.length : next + 1;
        } else {
          place = text.lastIndexOf("\n", start - 1) + 1;
          if (start === 0) place = 0;
        }
        // Twice on the same line.
        if (out !== "" && place === at) continue;
        out += text.slice(at, place) + wholeLines(now);
        at = place;
      }
      this.text = out + text.slice(at);
      return found.length;
    }
    before(anchor, now, count) {
      return this.#insert(anchor, now, count, false);
    }
    after(anchor, now, count) {
      return this.#insert(anchor, now, count, true);
    }
    append(now) {
      string(now, "the new text");
      this.text = (this.exists ? this.text : "") + wholeLines(now);
    }
    symbol(name) {
      const text = this.text;
      const [start, end] = native.symbol(this.#path, text, string(name, "the name"));
      return text.split("\n").slice(start - 1, end).join("\n") + "\n";
    }
    cut(name) {
      const text = this.text;
      const [start, end] = native.symbol(this.#path, text, string(name, "the name"));
      const lines = text.split("\n");
      const taken = lines.splice(start - 1, end - start + 1);
      // One empty line stays between what was above and below.
      const above = start === 1 || lines[start - 2].trim() === "";
      if (above && (lines[start - 1] ?? "").trim() === "" && lines.length > start) lines.splice(start - 1, 1);
      else if (above && start > 1 && lines.length === start) lines.splice(start - 2, 1);
      this.text = lines.join("\n");
      return taken.join("\n") + "\n";
    }
    get(path) {
      const found = native.get(this.#path, this.text, keys(path));
      return found === undefined ? undefined : JSON.parse(found);
    }
    set(path, value) {
      const json = JSON.stringify(value);
      if (json === undefined) throw new TypeError(`cannot set ${kind(value)}`);
      this.text = native.set(this.#path, this.text, keys(path), json);
    }
    unset(path) {
      const out = native.unset(this.#path, this.text, keys(path));
      if (out !== undefined) this.text = out;
      return out !== undefined;
    }
  }

  const known = new Map();
  globalThis.file = (path) => {
    const name = native.name(path === undefined ? null : String(path));
    if (!known.has(name)) known.set(name, new File(name));
    return known.get(name);
  };
  Object.defineProperty(globalThis, "files", { get: () => native.names().map((name) => file(name)) });
  const shown = (value) =>
    typeof value === "string" || value instanceof File || value instanceof RegExp || typeof value === "function"
      ? String(value)
      : (JSON.stringify(value) ?? String(value));
  globalThis.print = (...values) => native.print(values.map(shown).join(" "));
  globalThis.console = { log: print, info: print, warn: print, error: print };
});
