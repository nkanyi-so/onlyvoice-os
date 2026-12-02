import React from "react";
import ReactDOM from "react-dom/client";
import App from "./window/App";
import Pill from "./pill/Pill";
import PillStates from "./pill/PillStates";

// The pill's window loads index.html#hud; everything else is the main
// window. #pill-states is a page of every pill state, for checking by eye.
const hash = window.location.hash;
if (hash === "#hud") document.documentElement.classList.add("pill-window");
const root =
  hash === "#hud" ? (
    <Pill />
  ) : hash === "#pill-states" ? (
    <PillStates />
  ) : (
    <App />
  );

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>{root}</React.StrictMode>,
);
