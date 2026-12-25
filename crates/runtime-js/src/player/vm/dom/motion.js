(native) => {
  const VALUE_TAG = Symbol.for("impasto.motionValue");
  const SPEC_TAG = Symbol.for("impasto.animationSpec");

  const isValue = (v) => Boolean(v && typeof v === "object" && v[VALUE_TAG] === true);
  const isSpec = (v) => Boolean(v && typeof v === "object" && v[SPEC_TAG] === true);

  const parseAngleOrNumber = (v, prop) => {
    if (typeof v === "number") return v;
    if (prop === "rotate" && typeof v === "string") {
      const s = v.trim();
      if (s.endsWith("deg")) return (Number(s.slice(0, -3)) * Math.PI) / 180;
      if (s.endsWith("turn")) return Number(s.slice(0, -4)) * Math.PI * 2;
      if (s.endsWith("rad")) return Number(s.slice(0, -3));
      const n = Number(s);
      if (Number.isFinite(n)) return n;
    }
    throw new TypeError(`Invalid motion value for ${prop ?? "target"}: ${String(v)}`);
  };

  const assertClampBounds = (min, max, name) => {
    const lo = Number(min);
    const hi = Number(max);
    if (!Number.isFinite(lo) || !Number.isFinite(hi) || lo > hi) {
      throw new RangeError(`${name} requires finite bounds with min <= max`);
    }
    return [lo, hi];
  };

  const derivedInputs = new Map();
  const derivedConsumers = new Map();
  const derivedDisposers = new Map();

  const incConsumer = (id) => {
    derivedConsumers.set(id, (derivedConsumers.get(id) ?? 0) + 1);
  };

  const decConsumer = (id, cascade) => {
    const next = (derivedConsumers.get(id) ?? 0) - 1;
    if (next <= 0) {
      derivedConsumers.delete(id);
      if (cascade) {
        const dispose = derivedDisposers.get(id);
        if (dispose) dispose();
      }
    } else {
      derivedConsumers.set(id, next);
    }
  };

  const makeValueHandle = (id, mutable, inputHandles = []) => {
    let alive = true;
    const ownedInputs = [];
    if (!mutable) {
      for (let i = 0; i < inputHandles.length; i++) {
        const dep = inputHandles[i];
        if (isValue(dep) && !dep.__mutable) {
          ownedInputs.push(dep.__id);
          incConsumer(dep.__id);
        }
      }
      if (ownedInputs.length > 0) {
        derivedInputs.set(id, ownedInputs);
      }
    }
    const dispose = () => {
      if (!alive) return;
      alive = false;
      derivedDisposers.delete(id);
      derivedConsumers.delete(id);
      const inputs = derivedInputs.get(id);
      if (inputs) {
        derivedInputs.delete(id);
        for (let i = 0; i < inputs.length; i++) {
          decConsumer(inputs[i], true);
        }
      }
      native.releaseValue(id);
    };
    if (!mutable) {
      derivedDisposers.set(id, dispose);
    }
    const handle = {
      [VALUE_TAG]: true,
      __id: id,
      __mutable: mutable,
      get() {
        return alive ? native.getValue(id) : 0;
      },
      set(v) {
        if (!mutable) throw new TypeError("Cannot set a derived motion value");
        if (alive) native.setValue(id, Number(v));
      },
      setOffset(offset) {
        if (!mutable) throw new TypeError("Cannot setOffset on a derived motion value");
        if (alive) native.setOffset(id, Number(offset));
      },
      flattenOffset() {
        if (!mutable) throw new TypeError("Cannot flattenOffset on a derived motion value");
        if (alive) native.flattenOffset(id);
      },
      extractOffset() {
        if (!mutable) throw new TypeError("Cannot extractOffset on a derived motion value");
        if (alive) native.extractOffset(id);
      },
      dispose,
      add(other) { return add(handle, other); },
      sub(other) { return subtract(handle, other); },
      mul(other) { return multiply(handle, other); },
      div(other) { return divide(handle, other); },
      mod(divisor) { return modulo(handle, divisor); },
      clamp(min, max) {
        const [lo, hi] = assertClampBounds(min, max, "clamp");
        return makeValueHandle(native.createDerived("clamp", [id, lo, hi]), false, [handle]);
      },
      interpolate(config) { return interpolate(handle, config); },
      diffClamp(min, max) { return diffClamp(handle, min, max); },
    };
    return handle;
  };

  const motionValue = (initial = 0) => {
    const n = Number(initial);
    if (!Number.isFinite(n)) throw new TypeError("motionValue requires a finite number");
    return makeValueHandle(native.createValue(n), true);
  };

  const binaryOp = (name, constRight, constLeft, a, b) => {
    if (isValue(a) && isValue(b)) {
      return makeValueHandle(native.createDerived(name, [a.__id, b.__id]), false, [a, b]);
    }
    if (isValue(a) && typeof b === "number") {
      return makeValueHandle(native.createDerived(constRight, [a.__id, b]), false, [a]);
    }
    if (typeof a === "number" && isValue(b)) {
      if (constLeft) {
        return makeValueHandle(native.createDerived(constLeft, [a, b.__id]), false, [b]);
      }
      return makeValueHandle(native.createDerived(constRight, [b.__id, a]), false, [b]);
    }
    throw new TypeError(`${name} requires at least one MotionValue/DerivedValue and a number or value`);
  };

  const add = (a, b) => binaryOp("add", "addConst", null, a, b);
  const subtract = (a, b) => binaryOp("sub", "subConst", "constSub", a, b);
  const multiply = (a, b) => binaryOp("mul", "mulConst", null, a, b);
  const divide = (a, b) => binaryOp("div", "divConst", "constDiv", a, b);
  const modulo = (a, divisor) => {
    if (!isValue(a) || typeof divisor !== "number") {
      throw new TypeError("modulo requires (MotionValue, number)");
    }
    return makeValueHandle(native.createDerived("mod", [a.__id, divisor]), false, [a]);
  };

  const interpolate = (input, config) => {
    if (!isValue(input)) throw new TypeError("interpolate requires a MotionValue/DerivedValue");
    if (!config || !Array.isArray(config.inputRange) || !Array.isArray(config.outputRange)) {
      throw new TypeError("interpolate requires { inputRange, outputRange }");
    }
    const ext = config.extrapolate ?? "extend";
    const extLeft = config.extrapolateLeft ?? ext;
    const extRight = config.extrapolateRight ?? ext;
    const id = native.createDerived("interpolate", [
      input.__id,
      config.inputRange.map(Number),
      config.outputRange.map((v) => parseAngleOrNumber(v, "rotate")),
      extLeft,
      extRight,
    ]);
    return makeValueHandle(id, false, [input]);
  };

  const diffClamp = (input, min, max) => {
    if (!isValue(input)) throw new TypeError("diffClamp requires a MotionValue/DerivedValue");
    const [lo, hi] = assertClampBounds(min, max, "diffClamp");
    return makeValueHandle(native.createDerived("diffClamp", [input.__id, lo, hi]), false, [input]);
  };

  const bindMotion = (node, bindings) => {
    if (!bindings || typeof bindings !== "object") {
      throw new TypeError("bindMotion requires a bindings object");
    }
    const ids = [];
    const boundDerived = [];
    try {
      for (const key of Object.keys(bindings)) {
        const val = bindings[key];
        if (val === undefined) continue;
        if (!isValue(val)) {
          throw new TypeError(`bindMotion binding "${key}" must be a MotionValue or DerivedValue`);
        }
        const bindingId = native.bindNode(val.__id, node, key);
        ids.push(bindingId);
        if (!val.__mutable) {
          incConsumer(val.__id);
          boundDerived.push(val.__id);
        }
      }
    } catch (error) {
      for (let i = 0; i < boundDerived.length; i++) {
        decConsumer(boundDerived[i], false);
      }
      for (let i = 0; i < ids.length; i++) {
        native.unbind(ids[i]);
      }
      throw error;
    }
    let active = true;
    const unbind = () => {
      if (!active) return;
      active = false;
      for (let i = 0; i < boundDerived.length; i++) {
        decConsumer(boundDerived[i], false);
      }
      for (let i = 0; i < ids.length; i++) {
        native.unbind(ids[i]);
      }
    };
    if (native.onCleanup) {
      native.onCleanup(unbind);
    }
    return unbind;
  };

  const bindScroll = (scrollNode, target, options) => {
    if (!isValue(target) || !target.__mutable) {
      throw new TypeError("bindScroll requires a mutable MotionValue target");
    }
    const axis = options && options.axis ? String(options.axis) : "y";
    const includeOverscroll = Boolean(options && options.includeOverscroll);
    const id = native.bindScroll(scrollNode, axis, includeOverscroll, target.__id);
    let active = true;
    const unbind = () => {
      if (!active) return;
      active = false;
      native.unbind(id);
    };
    if (native.onCleanup) {
      native.onCleanup(unbind);
    }
    return unbind;
  };

  const freezeSpec = (spec) => Object.freeze({ [SPEC_TAG]: true, ...spec });

  const parseFromTo = (toOrRange, prop) => {
    if (Array.isArray(toOrRange) && toOrRange.length === 2) {
      return {
        from: parseAngleOrNumber(toOrRange[0], prop),
        to: parseAngleOrNumber(toOrRange[1], prop),
      };
    }
    return { from: undefined, to: parseAngleOrNumber(toOrRange, prop) };
  };

  const expandTargets = (target, second, third, builder) => {
    if (isValue(target)) {
      if (!target.__mutable) throw new TypeError("Cannot animate a derived MotionValue directly");
      return builder({ valueId: target.__id, prop: null }, second, third || {});
    }
    // Node + target map: { opacity: [0, 1], translateY: [24, 0] }
    if (second && typeof second === "object" && !Array.isArray(second)) {
      const keys = Object.keys(second);
      const specs = keys.map((prop) => builder({ node: target, prop }, second[prop], third || {}));
      return specs.length === 1 ? specs[0] : parallel(...specs);
    }
    throw new TypeError("Animation target must be a MotionValue or (node, targets)");
  };

  const timing = (target, toOrRange, options) =>
    expandTargets(target, toOrRange, options, (dest, val, opts) => {
      const { from, to } = parseFromTo(val, dest.prop);
      return freezeSpec({
        kind: "timing",
        ...dest,
        from: opts.from !== undefined ? parseAngleOrNumber(opts.from, dest.prop) : from,
        to,
        duration: opts.duration !== undefined ? Number(opts.duration) : 300,
        easing: opts.easing ?? "easeInOut",
        delay: opts.delay !== undefined ? Number(opts.delay) : 0,
        frameRate: opts.frameRate,
      });
    });

  const spring = (target, toOrRange, options) =>
    expandTargets(target, toOrRange, options, (dest, val, opts) => {
      const { from, to } = parseFromTo(val, dest.prop);
      return freezeSpec({
        kind: "spring",
        ...dest,
        from: opts.from !== undefined ? parseAngleOrNumber(opts.from, dest.prop) : from,
        to,
        stiffness: opts.stiffness !== undefined ? Number(opts.stiffness) : 280,
        damping: opts.damping !== undefined ? Number(opts.damping) : 24,
        mass: opts.mass !== undefined ? Number(opts.mass) : 1,
        velocity: opts.velocity !== undefined ? Number(opts.velocity) : undefined,
        restDisplacement: opts.restDisplacement,
        restVelocity: opts.restVelocity,
        delay: opts.delay !== undefined ? Number(opts.delay) : 0,
        frameRate: opts.frameRate,
      });
    });

  const decay = (target, options) => {
    if (isValue(target)) {
      if (!target.__mutable) throw new TypeError("Cannot animate a derived MotionValue directly");
      const opts = options || {};
      return freezeSpec({
        kind: "decay",
        valueId: target.__id,
        prop: null,
        from: opts.from !== undefined ? Number(opts.from) : undefined,
        velocity: opts.velocity !== undefined ? Number(opts.velocity) : undefined,
        deceleration: opts.deceleration !== undefined ? Number(opts.deceleration) : 0.998,
        clamp: opts.clamp,
        bounce: Boolean(opts.bounce),
        frameRate: opts.frameRate,
      });
    }
    throw new TypeError("decay requires a mutable MotionValue target");
  };

  const keyframes = (target, stopsOrMap, options) => {
    if (isValue(target)) {
      if (!target.__mutable) throw new TypeError("Cannot animate a derived MotionValue directly");
      const opts = options || {};
      const stops = normalizeKeyframes(stopsOrMap, null);
      return freezeSpec({
        kind: "keyframes",
        valueId: target.__id,
        prop: null,
        duration: opts.duration !== undefined ? Number(opts.duration) : 300,
        stops,
        delay: opts.delay !== undefined ? Number(opts.delay) : 0,
        frameRate: opts.frameRate,
      });
    }
    if (stopsOrMap && typeof stopsOrMap === "object" && !Array.isArray(stopsOrMap)) {
      const opts = options || {};
      const specs = Object.keys(stopsOrMap).map((prop) =>
        freezeSpec({
          kind: "keyframes",
          node: target,
          prop,
          duration: opts.duration !== undefined ? Number(opts.duration) : 300,
          stops: normalizeKeyframes(stopsOrMap[prop], prop),
          delay: opts.delay !== undefined ? Number(opts.delay) : 0,
          frameRate: opts.frameRate,
        })
      );
      return specs.length === 1 ? specs[0] : parallel(...specs);
    }
    throw new TypeError("keyframes requires (MotionValue, stops) or (node, { prop: stops })");
  };

  const normalizeKeyframes = (stops, prop) => {
    if (!Array.isArray(stops) || stops.length < 2) {
      throw new TypeError("keyframes requires an array of at least 2 stops");
    }
    const last = stops.length - 1;
    return stops.map((entry, idx) => {
      if (typeof entry === "number" || typeof entry === "string") {
        return {
          offset: idx / last,
          value: parseAngleOrNumber(entry, prop),
          easing: "linear",
        };
      }
      return {
        offset: entry.offset !== undefined ? Number(entry.offset) : idx / last,
        value: parseAngleOrNumber(entry.value, prop),
        easing: entry.easing ?? "linear",
      };
    });
  };

  const delay = (durationMs) =>
    freezeSpec({ kind: "delay", duration: Math.max(0, Number(durationMs)) });

  const flattenSpecs = (args) => {
    const out = [];
    for (let i = 0; i < args.length; i++) {
      const item = args[i];
      if (Array.isArray(item)) {
        for (let j = 0; j < item.length; j++) out.push(item[j]);
      } else if (item !== undefined && item !== null) {
        out.push(item);
      }
    }
    for (let i = 0; i < out.length; i++) {
      if (!isSpec(out[i])) throw new TypeError("Combinator arguments must be AnimationSpec objects");
    }
    return out;
  };

  const sequence = (...args) => freezeSpec({ kind: "sequence", children: flattenSpecs(args) });
  const parallel = (...args) => freezeSpec({ kind: "parallel", children: flattenSpecs(args) });

  const stagger = (delayMs, specs, options) => {
    const items = flattenSpecs([specs]);
    const step = Math.max(0, Number(delayMs));
    const from = options && options.from !== undefined ? options.from : "first";
    let origin = 0;
    if (from === "last") origin = Math.max(0, items.length - 1);
    else if (from === "center") origin = (items.length - 1) / 2;
    else if (typeof from === "number" && Number.isFinite(from)) origin = from;

    if (origin === 0) {
      return freezeSpec({ kind: "stagger", delay: step, children: items });
    }
    const delayed = items.map((child, idx) => {
      const offset = Math.abs(idx - origin) * step;
      return offset > 0 ? sequence(delay(offset), child) : child;
    });
    return parallel(...delayed);
  };

  const loop = (spec, options) => {
    if (!isSpec(spec)) throw new TypeError("loop requires an AnimationSpec");
    const iterations = options && options.iterations !== undefined
      ? Math.max(0, Math.floor(Number(options.iterations)))
      : undefined;
    return freezeSpec({ kind: "loop", body: spec, iterations });
  };

  const play = (spec, options) => {
    if (!isSpec(spec)) throw new TypeError("play requires an AnimationSpec");
    const opts = options || {};
    const handle = native.playTimeline(spec, {
      startPolicy: opts.startPolicy ?? "firstDisplayFrame",
      frameRate: opts.frameRate ?? spec.frameRate,
    });
    return {
      get id() { return handle.id; },
      get finished() { return handle.finished; },
      stop() { native.stopTimeline(handle.id); },
      finish() { native.finishTimeline(handle.id); },
    };
  };

  const animateV2 = (node, targets, options) => {
    const opts = options || {};
    const kind = opts.type ?? (opts.duration !== undefined ? "timing" : "spring");
    const spec = kind === "timing"
      ? timing(node, targets, opts)
      : kind === "keyframes"
        ? keyframes(node, targets, opts)
        : spring(node, targets, opts);
    return play(spec, {
      startPolicy: opts.startPolicy ?? "firstDisplayFrame",
      frameRate: opts.frameRate,
    });
  };

  const createMotion = (customPresets) => {
    const presets = {
      fadeIn: (node, opts = {}) =>
        timing(node, { opacity: [0, 1] }, { duration: 180, easing: "easeOut", ...opts }),
      fadeOut: (node, opts = {}) =>
        timing(node, { opacity: [1, 0] }, { duration: 150, easing: "easeIn", ...opts }),
      scaleIn: (node, opts = {}) =>
        parallel(
          timing(node, { opacity: [0, 1] }, { duration: 160, easing: "easeOut", ...opts }),
          spring(node, { scale: [0.92, 1] }, { stiffness: 320, damping: 24, ...opts }),
        ),
      slideIn: (node, opts = {}) =>
        parallel(
          timing(node, { opacity: [0, 1] }, { duration: 180, easing: "easeOut", ...opts }),
          spring(
            node,
            { translateY: [opts.distance ?? 24, 0] },
            { stiffness: 320, damping: 26, ...opts },
          ),
        ),
      springPop: (node, opts = {}) =>
        spring(node, { scale: [opts.from ?? 0.9, 1] }, { stiffness: 380, damping: 20, ...opts }),
      ...(customPresets || {}),
    };
    return {
      ...presets,
      play,
      animate: animateV2,
      timing,
      spring,
      decay,
      keyframes,
      delay,
      sequence,
      parallel,
      stagger,
      loop,
    };
  };

  return {
    motionValue,
    add,
    subtract,
    multiply,
    divide,
    modulo,
    interpolate,
    diffClamp,
    bindMotion,
    bindScroll,
    timing,
    spring,
    decay,
    keyframes,
    delay,
    sequence,
    parallel,
    stagger,
    loop,
    play,
    animateV2,
    createMotion,
  };
}
