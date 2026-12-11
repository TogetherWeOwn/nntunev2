import assert from 'node:assert/strict';

export const START = Date.UTC(2031, 0, 1);
export const plain = (value) => value === undefined ? undefined : structuredClone(value);
const bytes = (value) => Buffer.byteLength(JSON.stringify(value), 'utf8');

export class Clock {
  constructor(now = START) { this.now = now; this.timers = new Map(); this.nextId = 1; }
  setTimeout = (callback, delay = 0, ...args) => {
    const id = this.nextId++;
    this.timers.set(id, { at: this.now + Number(delay), callback: () => callback(...args) });
    return id;
  };
  clearTimeout = (id) => { this.timers.delete(id); };
  async tick(ms) {
    const end = this.now + ms;
    for (let i = 0; i < 1000; i += 1) {
      const due = [...this.timers].filter(([, timer]) => timer.at <= end)
        .sort((a, b) => a[1].at - b[1].at)[0];
      if (!due) { this.now = end; return; }
      this.now = due[1].at;
      this.timers.delete(due[0]);
      due[1].callback();
      for (let j = 0; j < 30; j += 1) await Promise.resolve();
    }
    assert.fail('runtime scheduled an unbounded local timer loop');
  }
}

// Storage returns independent structured clones, including inside transactions.
// Transaction changes/alarm updates are atomic and rolled back on rejection.
// Direct I/O is synchronous-before-resolution, as with the DO storage input gate.
export class Storage {
  constructor(clock) {
    this.clock = clock;
    this.data = new Map();
    this.alarm = null;
    this.history = [];
    this.accesses = [];
    this.openTransactions = 0;
    this.lock = Promise.resolve();
  }
  snapshot() { return { values: [...this.data].map(([key, value]) => [key, plain(value)]), alarm: this.alarm }; }
  record() { this.history.push(this.snapshot()); }
  view(data, alarmBox, record) {
    const validate = (value) => {
      assert.ok(bytes(value) <= 65536, 'each durable storage value must be <=64KiB serialized');
    };
    return {
      get: async (key) => {
        this.accesses.push('get');
        return Array.isArray(key)
          ? new Map(key.filter((k) => data.has(k)).map((k) => [k, plain(data.get(k))]))
          : plain(data.get(key));
      },
      put: async (key, value) => {
        const entries = typeof key === 'string' ? [[key, value]] : Object.entries(key);
        for (const [, item] of entries) validate(item);
        for (const [name, item] of entries) data.set(name, plain(item));
        record();
      },
      delete: async (key) => {
        const keys = Array.isArray(key) ? key : [key];
        let deleted = 0;
        for (const name of keys) if (data.delete(name)) deleted += 1;
        record();
        return Array.isArray(key) ? deleted : deleted > 0;
      },
      deleteAll: async () => { data.clear(); record(); },
      list: async (options = {}) => {
        this.accesses.push('list');
        let entries = [...data].filter(([key]) =>
          (options.prefix === undefined || key.startsWith(options.prefix))
          && (options.start === undefined || key >= options.start)
          && (options.startAfter === undefined || key > options.startAfter)
          && (options.end === undefined || key < options.end))
          .sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
        if (options.reverse) entries.reverse();
        if (options.limit !== undefined) entries = entries.slice(0, options.limit);
        return new Map(entries.map(([key, value]) => [key, plain(value)]));
      },
      getAlarm: async () => { this.accesses.push('getAlarm'); return alarmBox.get(); },
      setAlarm: async (time) => {
        const value = Number(time);
        assert.ok(Number.isFinite(value), 'alarm deadline must be finite');
        alarmBox.set(value); record();
      },
      deleteAlarm: async () => { alarmBox.set(null); record(); },
      sync: async () => {},
    };
  }
  api() {
    return {
      ...this.view(this.data, { get: () => this.alarm, set: (value) => { this.alarm = value; } }, () => this.record()),
      transaction: async (callback) => {
        const previous = this.lock;
        let release;
        this.lock = new Promise((resolve) => { release = resolve; });
        await previous;
        const copy = new Map([...this.data].map(([key, value]) => [key, plain(value)]));
        let alarm = this.alarm;
        this.openTransactions += 1;
        try {
          const value = await callback(this.view(copy, { get: () => alarm, set: (time) => { alarm = time; } }, () => {}));
          this.data.clear();
          for (const [key, item] of copy) this.data.set(key, item);
          this.alarm = alarm;
          this.record();
          return value;
        } finally { this.openTransactions -= 1; release(); }
      },
    };
  }
}

export function response(status = 200, headers = {}) {
  const audit = { readBytes: 0, cancelled: false };
  const body = new ReadableStream({
    pull(controller) {
      const chunk = new TextEncoder().encode('SYNTHETIC_PRIVATE_2837 SYNTHETIC_STACK_2837 '.repeat(20));
      audit.readBytes += chunk.byteLength; controller.enqueue(chunk);
    },
    cancel() { audit.cancelled = true; },
  }, { highWaterMark: 0 });
  const value = new Response(body, { status, headers });
  for (const name of ['text', 'json', 'arrayBuffer', 'blob', 'formData']) {
    Object.defineProperty(value, name, { value: async () => assert.fail('response body must be consumed/cancelled boundedly') });
  }
  return { value, audit };
}
