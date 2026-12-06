// The window only exchanges messages and saves JSON. It never imports solver.js.
export function runD1Worker(request) {
  return new Promise((resolve, reject) => {
    const worker = new Worker(new URL("./capture_d1_wasm.mjs", import.meta.url), {type: "module"});
    const finish = (callback, value) => {
      worker.terminate();
      callback(value);
    };
    worker.onmessage = ({data}) => {
      if (data?.type === "result") finish(resolve, data.value);
      else if (data?.type === "error") {
        const {name, message, stack} = data.error;
        const error = new Error(message);
        error.name = name;
        if (stack) error.stack = stack;
        finish(reject, error);
      } else finish(reject, Error("Unexpected D1 worker response"));
    };
    worker.onerror = (event) => {
      event.preventDefault();
      const error = event.error ?? Error(event.message || "D1 worker could not start");
      finish(reject, error);
    };
    worker.onmessageerror = () => finish(reject, Error("Could not read the D1 worker response"));
    try { worker.postMessage(request); }
    catch (error) { finish(reject, error); }
  });
}

export async function downloadD1(label) {
  const result = await runD1Worker({type: "capture", label});
  const url = URL.createObjectURL(new Blob([JSON.stringify(result, null, 2)], {type: "application/json"}));
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = label + "-wasm.json";
  anchor.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
