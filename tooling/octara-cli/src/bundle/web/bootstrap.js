import init, { mount } from "./app.js";

await init();
const root = document.getElementById("octara");
const app = mount(root);
window.addEventListener("pagehide", event => {
    if (!event.persisted) app.free();
});
