// A property inspector: every field with a `name` is that setting of the action.
//
//   data-global           the field is a plugin-wide (global) setting instead
//   data-secret="x"       a password or token: sent to the plugin ({event: "setSecret", name: "x", value}),
//                         which keeps it in the OS credential store; never saved in settings
//   data-source="x"       a select or datalist whose options the plugin sends: asked with {event: "x"},
//                         answered with {event: "x", items: [{value, label}]}
//   data-default="v"      what a list shows while nothing is saved
//   data-send="x"         a button that tells the plugin {event: "x"} (pairing and the like)
//   data-fill="x"         a button (data-into="name") that asks for one value: the first item answered
//   data-depends="a b"    ask for those options again when setting a or b changes
//   data-show-if="name"   show the row while that checkbox is on; "name=a|b": while name is a or b
//   data-status           the plugin's status line, sent as {event: "status", text}
//
// The plugin can send {event: "refresh"} to have every list asked for again.
(() => {
  let socket, uuid, action, settings = {}, globals = {};
  const all = () => [...document.querySelectorAll("input[name], select[name], textarea[name]")];
  const own = () => all().filter((f) => !("global" in f.dataset));
  const global = () => all().filter((f) => "global" in f.dataset);
  const sources = () => [...document.querySelectorAll("select[data-source], datalist[data-source]")];
  const send = (event, payload) => socket.send(JSON.stringify(event === "sendToPlugin" ? { event, action, context: uuid, payload } : { event, context: uuid, payload }));
  const ask = (list) => send("sendToPlugin", { event: list.dataset.source });
  const fills = {};

  function showRows() {
    for (const row of document.querySelectorAll("[data-show-if]")) {
      const [name, values] = row.dataset.showIf.split("=");
      const field = document.querySelector(`[name="${name}"]`);
      if (!field) continue;
      row.hidden = values === undefined ? !(field.type === "checkbox" ? field.checked : field.value) : !values.split("|").includes(field.value);
    }
  }

  function fill(fields, values) {
    for (const field of fields) {
      const value = values[field.name];
      if (value === undefined || field === document.activeElement) continue;
      if (field.type === "checkbox") field.checked = value === true || value === "true";
      else {
        // A choice that arrives before its options is kept as one.
        if (field.tagName === "SELECT" && ![...field.options].some((o) => o.value === value)) field.add(new Option(value, value));
        field.value = value;
      }
    }
    showRows();
  }

  const read = (fields, into) => {
    for (const field of fields) into[field.name] = field.type === "checkbox" ? field.checked : field.value;
    return into;
  };

  function changed(field) {
    if ("global" in field.dataset) return send("setGlobalSettings", read(global(), globals));
    send("setSettings", read(own(), settings));
    showRows();
    for (const select of sources()) {
      if ((select.dataset.depends || "").split(" ").includes(field.name)) ask(select);
    }
  }

  function options(select, items) {
    if (select.tagName === "DATALIST") return select.replaceChildren(...items.map((i) => new Option(i.label, i.value)));
    const wanted = settings[select.name] ?? select.dataset.default;
    const blank = items.some((i) => i.value === wanted) || !wanted ? [] : [new Option(wanted, wanted)];
    if (!wanted) blank.push(new Option("Choose…", ""));
    select.replaceChildren(...blank, ...items.map((i) => new Option(i.label, i.value)));
    select.value = wanted || "";
  }

  window.connectElgatoStreamDeckSocket = (port, inUuid, registerEvent, info, actionInfo) => {
    const start = JSON.parse(actionInfo);
    uuid = inUuid;
    action = start.action;
    settings = start.payload.settings || {};
    socket = new WebSocket(`ws://127.0.0.1:${port}`);
    socket.onopen = () => {
      socket.send(JSON.stringify({ event: registerEvent, uuid }));
      fill(own(), settings);
      if (global().length) send("getGlobalSettings");
      sources().forEach(ask);
      if (document.querySelector("[data-status]")) send("sendToPlugin", { event: "status" });
    };
    socket.onmessage = ({ data }) => {
      const message = JSON.parse(data);
      if (message.event === "didReceiveSettings") {
        settings = message.payload.settings;
        fill(own(), settings);
      } else if (message.event === "didReceiveGlobalSettings") {
        globals = message.payload.settings;
        fill(global(), globals);
      } else if (message.event === "sendToPropertyInspector") {
        const { event, items, text } = message.payload || {};
        if (event === "refresh") sources().forEach(ask);
        else if (event === "status") document.querySelector("[data-status]")?.replaceChildren(text);
        else if (items) {
          const into = fills[event] && document.querySelector(`[name="${fills[event]}"]`);
          if (into && items.length) {
            delete fills[event];
            into.value = items[0].value;
            changed(into);
          }
          sources().filter((s) => s.dataset.source === event).forEach((s) => options(s, items));
        }
      }
    };
    for (const field of all()) {
      const when = field.tagName === "SELECT" || field.type === "checkbox" ? "change" : "input";
      field.addEventListener(when, () => changed(field));
    }
    for (const button of document.querySelectorAll("button[data-fill]")) {
      button.addEventListener("click", () => {
        fills[button.dataset.fill] = button.dataset.into;
        send("sendToPlugin", { event: button.dataset.fill });
      });
    }
    for (const button of document.querySelectorAll("button[data-send]")) {
      button.addEventListener("click", () => send("sendToPlugin", { event: button.dataset.send }));
    }
    for (const field of document.querySelectorAll("[data-secret]")) {
      field.addEventListener("change", () => send("sendToPlugin", { event: "setSecret", name: field.dataset.secret, value: field.value }));
    }
  };
})();
