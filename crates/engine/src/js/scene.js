(function (global) {
  "use strict";
  var core = global.__scene;
  var typedPrototype = Object.getPrototypeOf(Uint8Array.prototype);
  var typedBuffer = Object.getOwnPropertyDescriptor(typedPrototype, "buffer").get;
  var typedOffset = Object.getOwnPropertyDescriptor(typedPrototype, "byteOffset").get;
  var typedLength = Object.getOwnPropertyDescriptor(typedPrototype, "byteLength").get;
  var applyIntrinsic = Reflect.apply;
  var ByteView = Uint8Array;
  core._bytesView = function (value) {
    var buffer;
    try { buffer = applyIntrinsic(typedBuffer, value, []); }
    catch (_) { return null; }
    return new ByteView(buffer, applyIntrinsic(typedOffset, value, []), applyIntrinsic(typedLength, value, []));
  };

  // An insertion range owns only its current ids. Geometry stays in Tree.
  function normalize(value, out, texts, previous, previousTexts, depth) {
    if (depth > 256) throw new RangeError("recursive JSX children");
    if (typeof value === "function") return normalize(value(), out, texts, previous, previousTexts, depth + 1);
    if (Array.isArray(value)) {
      for (var i = 0; i < value.length; i++) normalize(value[i], out, texts, previous, previousTexts, depth + 1);
    } else if (value !== undefined && value !== null && typeof value !== "boolean") {
      var native = typeof value === "number" && core._isNode(value);
      var node;
      if (native) node = value;
      else if (previousTexts[out.length] && core._isNode(previous[out.length])) {
        node = previous[out.length];
        core.setText(node, String(value));
      } else node = core._createTextNode(String(value));
      texts.push(!native);
      out.push(node);
    }
  }
  core._insertRange = function (parent, children, marker) {
    if (arguments.length > 2 && core._isNode(children)) return core._insertNode(parent, children, marker);
    var state = { current: [], texts: [] };
    return core._reactiveCall("createRenderEffect", function () {
      var out = [], texts = [];
      normalize(children, out, texts, state.current, state.texts, 0);
      state.texts = texts;
      return out;
    }, function (nodes) {
      if ((state.current.length || nodes.length) && core._isNode(parent)) {
        core._reconcileRange(parent, state.current, nodes, marker || 0);
      }
      state.current = nodes;
    });
  };
  core._append = function (parent, child) {
    if (core._isNode(child)) return core._insertNode(parent, child, 0);
    return core._insertRange(parent, child, 0);
  };

  // The compiler queues pure leaf writes during a render-effect flush.
  // Any synchronous scene operation drains them before accessing the tree.
  var batch = null;
  var last = null;
  var pendingLayoutSync = null;
  var commit = core._commitMutations;
  function flush() {
    if (!batch || !batch.length) return;
    var pending = batch;
    batch = [];
    last = new Map();
    commit(pending);
  }
  function enqueue(tag, node, key, value, group) {
    if (batch.length === 512) flush();
    var dedup = group + ":" + node + ":" + key;
    var previous = last.get(dedup);
    if (previous !== undefined) batch[previous] = null;
    last.set(dedup, batch.length);
    batch.push([tag, node, tag === 0 || tag === 3 ? value : key, value]);
  }

  // Inline patches can overlap scalar aliases. Flush across general style
  // operations, and keep the order of the remaining writes within each group.
  function primitive(value) {
    return value == null || typeof value === "number" || typeof value === "string"
      || typeof value === "boolean";
  }
  core._beginMutationBatch = function () {
    batch = [];
    last = new Map();
  };
  core._endMutationBatch = function () {
    try {
      flush();
      while (pendingLayoutSync) {
        var sync = pendingLayoutSync;
        pendingLayoutSync = null;
        try {
          sync();
        } catch (error) {
          if (!pendingLayoutSync) pendingLayoutSync = sync;
          throw error;
        }
      }
      flush();
    } finally {
      batch = last = null;
    }
  };
  core.scheduleLayoutSync = function (fn) {
    if (batch === null) {
      pendingLayoutSync = null;
      try {
        fn();
      } catch (error) {
        if (!pendingLayoutSync) pendingLayoutSync = fn;
        throw error;
      }
      return;
    }
    pendingLayoutSync = fn;
  };
  core._wrapRenderer = function (fn) {
    return function (...args) {
      flush();
      return applyIntrinsic(fn, this, args);
    };
  };
  for (const name of Object.keys(core)) {
    if (name === "Path2D" || name === "_reactiveCall" || name === "_isNode" || name === "_commitMutations"
      || name === "scheduleLayoutSync" || name === "_beginMutationBatch" || name === "_endMutationBatch" || name === "_wrapRenderer") continue;
    core[name] = core._wrapRenderer(core[name]);
  }
  core.queueText = function (node, value) {
    if (batch && typeof value === "string") enqueue(0, node, "", value, "text");
    else core.setText(node, value);
  };
  core.queueClass = function (node, value) {
    if (batch && typeof value === "string") enqueue(3, node, "", value, "class");
    else core.setClass(node, value);
  };
  core.queueInlineStyle = function (fn, node, selector, value) {
    if (batch && typeof selector === "string" && primitive(value)) {
      enqueue(1, node, selector, value, "inline");
    } else fn(node, selector, value);
  };
  core.queueScalarStyle = function (fn, node, opcode, value) {
    if (batch && primitive(value)) enqueue(2, node, opcode, value, "scalar");
    else fn(node, opcode, value);
  };

  delete global.__scene;
})(globalThis);
