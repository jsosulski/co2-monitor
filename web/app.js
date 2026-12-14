// Rust port of the Python Dash visualization (visualize/main.py), rendered with d3.js.
"use strict";

const YELLOW_LIMIT = 800;
const RED_LIMIT = 1200;
const REFRESH_MS = 10_000;
// "Poster"-scale margins: everything inside the plot is drawn larger.
const MARGIN = { top: 104, right: 118, bottom: 96, left: 118 };

// Chart height adapts to the viewport (~60%), clamped to a sensible range.
const chartHeight = () =>
  Math.min(900, Math.max(480, Math.round(window.innerHeight * 0.6)));

const state = {
  payload: null, // last successfully fetched data
};

const $ = (sel) => document.querySelector(sel);
const autoUpdateOn = () => $("#opt-auto").checked;
const useNaive = () => $("#opt-naive").checked;
const fixedYLim = () => $("#opt-fixed").checked;
const selectedInterval = () =>
  document.querySelector('input[name="interval"]:checked').value;

// ---------------------------------------------------------------- data fetch

async function fetchData() {
  const params = new URLSearchParams({
    interval: selectedInterval(),
    naive: useNaive() ? "true" : "false",
  });
  let payload;
  try {
    const res = await fetch(`/api/data?${params}`);
    if (!res.ok) throw new Error(`server returned ${res.status}`);
    payload = await res.json();
  } catch (err) {
    $("#current").innerHTML =
      `<span class="error">Could not load data: ${err.message}</span>`;
    return;
  }
  state.payload = payload;
  render(payload);
}

// ---------------------------------------------------------------- rendering

function render(payload) {
  const currentEl = $("#current");
  const chartEl = $("#chart");
  chartEl.replaceChildren();

  if (!payload || !payload.co2.length || !payload.temp.length) {
    currentEl.textContent = "Keine Daten im gewählten Zeitraum.";
    const svg = d3.select(chartEl)
      .append("svg")
      .attr("width", chartEl.clientWidth || 800)
      .attr("height", chartHeight());
    svg.append("text")
      .attr("x", "50%").attr("y", "50%")
      .attr("text-anchor", "middle")
      .attr("fill", "#888")
      .text("Keine Daten im gewählten Zeitraum.");
    return;
  }

  currentEl.textContent =
    `Aktuell: ${payload.co2_now} CO₂ (ppm) und ${payload.temp_now.toFixed(1)}°C`;

  const width = Math.max(320, chartEl.clientWidth || 800);
  const height = chartHeight();
  const innerW = width - MARGIN.left - MARGIN.right;
  const innerH = height - MARGIN.top - MARGIN.bottom;

  const svg = d3.select(chartEl)
    .append("svg")
    .attr("width", width)
    .attr("height", height);
  const g = svg.append("g").attr("transform", `translate(${MARGIN.left},${MARGIN.top})`);

  const co2 = payload.co2;
  const temp = payload.temp;

  // ---- scales
  const x = d3.scaleTime()
    .domain([new Date(co2[0][0] * 1000), new Date(co2[co2.length - 1][0] * 1000)])
    .range([0, innerW]);

  const autoscale = (vals) => {
    let lo = Infinity, hi = -Infinity;
    for (const v of vals) { if (v < lo) lo = v; if (v > hi) hi = v; }
    if (hi === lo) { lo -= 1; hi += 1; }
    const pad = 0.05 * (hi - lo);
    return [lo - pad, hi + pad];
  };

  const yTemp = d3.scaleLinear()
    .domain(fixedYLim()
      ? [payload.temp_min, payload.temp_max]
      : autoscale(temp.map((d) => d[1])))
    .range([innerH, 0]);

  const yCo2 = d3.scaleLinear()
    .domain(fixedYLim()
      ? [payload.co2_min, payload.co2_max]
      : autoscale(co2.map((d) => d[1])))
    .range([innerH, 0]);

  // ---- warning bands (CO2 axis, below the lines)
  const clippedBand = (lo, hi) => {
    const y0 = yCo2(lo), y1 = yCo2(hi);
    const top = Math.max(Math.min(y0, y1), 0);
    const bottom = Math.min(Math.max(y0, y1), innerH);
    return bottom > top ? { y: top, height: bottom - top } : null;
  };

  const bands = g.append("g");
  const yellow = clippedBand(YELLOW_LIMIT, RED_LIMIT);
  if (yellow) {
    bands.append("rect")
      .attr("x", 0).attr("y", yellow.y)
      .attr("width", innerW).attr("height", yellow.height)
      .attr("fill", "yellow").attr("opacity", 0.17);
  }
  const red = clippedBand(RED_LIMIT, payload.co2_max);
  if (red) {
    bands.append("rect")
      .attr("x", 0).attr("y", red.y)
      .attr("width", innerW).attr("height", red.height)
      .attr("fill", "red").attr("opacity", 0.12);
  }

  // ---- vertical gridlines (light, plotly_white style)
  const xTicks = x.ticks(Math.max(4, Math.floor(innerW / 150)));
  g.append("g").selectAll("line")
    .data(xTicks).join("line")
    .attr("x1", (d) => x(d)).attr("x2", (d) => x(d))
    .attr("y1", 0).attr("y2", innerH)
    .attr("stroke", "#ededed");

  // ---- traces: lines + markers
  const drawSeries = (data, yScale, color) => {
    const line = d3.line()
      .x((d) => x(d[0] * 1000))
      .y((d) => yScale(d[1]));
    g.append("path")
      .datum(data)
      .attr("fill", "none")
      .attr("stroke", color)
      .attr("stroke-width", 2.5)
      .attr("stroke-dasharray", "2,2")
      .attr("d", line);
    g.append("g").selectAll("circle")
      .data(data).join("circle")
      .attr("cx", (d) => x(d[0] * 1000))
      .attr("cy", (d) => yScale(d[1]))
      .attr("r", 3)
      .attr("fill", color);
  };

  drawSeries(co2, yCo2, "blue");
  drawSeries(temp, yTemp, "red");

  // ---- x axis with plotly-like multi-scale tick labels
  const fmtTime = d3.timeFormat("%H:%M");
  const fmtDate = d3.timeFormat("%b %d, %Y");
  const xAxis = g.append("g")
    .attr("transform", `translate(0,${innerH})`)
    .call(d3.axisBottom(x).tickValues(xTicks).tickSizeOuter(0));
  xAxis.selectAll(".tick text").each(function (d, i) {
    if (i === 0 || d.getDate() !== xTicks[i - 1].getDate()) {
      d3.select(this).append("tspan")
        .attr("x", 0).attr("dy", "1.1em")
        .text(fmtDate(d));
    }
  });

  // ---- temperature axis (left, red)
  const yAxisTemp = g.append("g")
    .call(d3.axisLeft(yTemp).ticks(6).tickSizeOuter(0));
  yAxisTemp.selectAll("text").attr("fill", "red");
  yAxisTemp.append("text")
    .attr("transform", "rotate(-90)")
    .attr("x", -innerH / 2).attr("y", -MARGIN.left + 30)
    .attr("text-anchor", "middle")
    .attr("fill", "red")
    .style("font-size", "1.8em")
    .text("Temperature (°C)");

  // ---- CO2 axis (right, blue)
  const yAxisCo2 = g.append("g")
    .attr("transform", `translate(${innerW},0)`)
    .call(d3.axisRight(yCo2).ticks(6).tickSizeOuter(0));
  yAxisCo2.selectAll("text").attr("fill", "blue");
  yAxisCo2.append("text")
    .attr("transform", "rotate(90)")
    .attr("x", innerH / 2).attr("y", -MARGIN.right + 34)
    .attr("text-anchor", "middle")
    .attr("fill", "blue")
    .style("font-size", "1.6em")
    .text("CO₂ (ppm)");

  // ---- axis line styling (light gray, plotly_white-ish)
  svg.selectAll(".domain, .tick line").attr("stroke", "#d5d5d5");

  // ---- chart title + legend (horizontal, top-left)
  svg.append("text")
    .attr("x", MARGIN.left).attr("y", 36)
    .style("font-size", "1.0em")
    .style("font-weight", "600")
    .text("CO₂ and Temperature Over Time");

  const legend = svg.append("g").attr("transform", `translate(${MARGIN.left},68)`);
  const legendItem = (xOff, color, label) => {
    const item = legend.append("g").attr("transform", `translate(${xOff},0)`);
    item.append("line")
      .attr("x1", 0).attr("x2", 28).attr("y1", 0).attr("y2", 0)
      .attr("stroke", color).attr("stroke-width", 2.5);
    item.append("text")
      .attr("x", 36).attr("y", 5)
      .style("font-size", "0.9em")
      .text(label);
  };
  legendItem(0, "blue", "CO₂ (ppm)");
  legendItem(210, "red", "Temperature (°C)");
}

// ---------------------------------------------------------------- controls

function onIntervalOrNaiveChange() {
  // Mirrors the Dash callback: with auto-update off nothing refreshes.
  if (autoUpdateOn()) fetchData();
}

$("#opt-auto").addEventListener("change", () => {
  if (autoUpdateOn()) fetchData();
});
$("#opt-naive").addEventListener("change", onIntervalOrNaiveChange);
document.querySelectorAll('input[name="interval"]')
  .forEach((el) => el.addEventListener("change", onIntervalOrNaiveChange));
$("#opt-fixed").addEventListener("change", () => {
  // Fixed y-limits are purely client-side: re-render from the cached payload.
  if (state.payload) render(state.payload);
});

setInterval(() => {
  if (autoUpdateOn()) fetchData();
}, REFRESH_MS);

let resizeTimer = null;
window.addEventListener("resize", () => {
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => {
    if (state.payload) render(state.payload);
  }, 150);
});

fetchData();
