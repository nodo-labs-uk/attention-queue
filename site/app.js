const root = document.documentElement;

// Theme: one button cycles auto, light and dark.
const order = ["auto", "light", "dark"];
const themeButton = document.getElementById("theme");
const themeTip = document.getElementById("theme-tip");
const themeName = document.getElementById("theme-name");

function showTheme(choice) {
  root.dataset.choice = choice;
  themeTip.textContent = themeName.textContent = `Theme: ${choice}`;
}

function setTheme(choice) {
  try {
    if (choice === "auto") localStorage.removeItem("theme");
    else localStorage.setItem("theme", choice);
  } catch {}
  if (choice === "auto") delete root.dataset.theme;
  else root.dataset.theme = choice;
  showTheme(choice);
}

showTheme(root.dataset.theme || "auto");
themeButton.addEventListener("click", () => {
  const now = root.dataset.choice;
  setTheme(order[(order.indexOf(now) + 1) % order.length]);
});

// Tab lists (install methods, features): click or arrow keys select.
const panelFor = (tab) => document.querySelector(`[role="tabpanel"][aria-labelledby="${tab.id}"]`);

for (const tablist of document.querySelectorAll('[role="tablist"]')) {
  const tabs = [...tablist.querySelectorAll('[role="tab"]')];

  const select = (chosen, focus) => {
    for (const tab of tabs) {
      const on = tab === chosen;
      tab.setAttribute("aria-selected", on);
      tab.tabIndex = on ? 0 : -1;
      panelFor(tab).hidden = on ? false : "until-found";
    }
    if (focus) {
      chosen.focus();
      chosen.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
  };

  tabs.forEach((tab) => tab.addEventListener("click", () => select(tab)));
  tablist.addEventListener("keydown", (e) => {
    const i = tabs.indexOf(document.activeElement);
    const next = {
      ArrowRight: i + 1, ArrowDown: i + 1, ArrowLeft: i - 1, ArrowUp: i - 1,
      Home: 0, End: tabs.length - 1,
    }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    select(tabs[(next + tabs.length) % tabs.length], true);
  });
  for (const tab of tabs) {
    panelFor(tab).addEventListener("beforematch", () => select(tab));
  }
}

// Copy buttons: the tip says whether it worked, then clears.
const timers = new WeakMap();
document.querySelectorAll("button[data-copy]").forEach((button) => {
  const tip = button.nextElementSibling;
  button.addEventListener("click", async () => {
    const text = document.getElementById(button.dataset.copy).innerText.trim();
    let ok = true;
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      ok = false;
    }
    clearTimeout(timers.get(button));
    const message = ok ? "Copied" : "Copy failed";
    // A repeated identical message is skipped by some screen readers.
    tip.textContent = tip.textContent === message ? `${message} ` : message;
    button.dataset.state = ok ? "copied" : "failed";
    timers.set(button, setTimeout(() => {
      tip.textContent = "";
      delete button.dataset.state;
    }, 2000));
  });
});
