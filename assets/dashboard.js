// Draws the dashboard's charts. Each [data-chart] holds the id of a JSON block:
// {x: [unix seconds], series: [{label, values: [numbers]}]}. uPlot is in the page
// before this script; nothing here reaches another host.
(function () {
  "use strict";
  var COLORS = {
    instance: "#0f766e",
    computer: "#c2410c",
    arrivals: "#0f766e",
    departures: "#b91c1c",
  };
  var HEIGHT = 240;

  function whole(u, values) {
    return values.map(function (v) {
      return Number.isInteger(v) ? String(v) : "";
    });
  }

  // A week or a month is one point: its tick is that point, labelled by its date
  // ("5 Jan", "Jan 2026"), UTC as the server counts. A day keeps uPlot's own axis.
  function dateLabel(unit, seconds) {
    var date = new Date(seconds * 1000);
    var format =
      unit === "month"
        ? { month: "short", year: "numeric", timeZone: "UTC" }
        : { day: "numeric", month: "short", timeZone: "UTC" };
    return date.toLocaleDateString("en-GB", format);
  }

  function draw(el) {
    var block = document.getElementById(el.dataset.chart);
    if (!block) return;
    var data = JSON.parse(block.textContent);
    var bars = el.dataset.kind === "bars";
    var unit = el.dataset.unit;
    var coarse = unit === "week" || unit === "month";
    var series = [coarse ? { value: function (u, v) { return v == null ? "--" : dateLabel(unit, v); } } : {}].concat(
      data.series.map(function (line) {
        var color = COLORS[line.label] || "#475569";
        var s = { label: line.label, stroke: color, width: 2 };
        if (bars) {
          s.fill = color;
          s.paths = uPlot.paths.bars({ size: [0.4, 60] });
          s.points = { show: false };
        }
        return s;
      }),
    );
    var plot = new uPlot(
      {
        width: Math.max(el.clientWidth, 240),
        height: HEIGHT,
        series: series,
        // The server counts days in UTC; the axis and the legend read them so, whatever
        // zone the browser is in (a UTC midnight would be 01:00 in Zurich).
        tzDate: function (ts) {
          return uPlot.tzDate(new Date(ts * 1000), "Etc/UTC");
        },
        scales: {
          x: { time: true },
          y: {
            range: function (u, min, max) {
              return [0, Math.max(max, 1)];
            },
          },
        },
        axes: [
          coarse
            ? {
                // Every point, or every second or third when they would touch;
                // the last (the current week or month) always has its label.
                splits: function (u) {
                  var room = Math.max(1, Math.floor(u.width / 70));
                  var step = Math.ceil(data.x.length / room);
                  var last = data.x.length - 1;
                  return data.x.filter(function (x, i) {
                    return (last - i) % step === 0;
                  });
                },
                values: function (u, ticks) {
                  return ticks.map(function (t) {
                    return dateLabel(unit, t);
                  });
                },
              }
            : {},
          { values: whole },
        ],
        legend: { live: true },
      },
      [data.x].concat(
        data.series.map(function (line) {
          return line.values;
        }),
      ),
      el,
    );
    var canvas = el.querySelector("canvas");
    if (canvas) {
      canvas.setAttribute("role", "img");
      canvas.setAttribute("aria-label", el.dataset.title || "chart");
    }
    if (window.ResizeObserver) {
      new ResizeObserver(function () {
        if (el.clientWidth > 0) plot.setSize({ width: el.clientWidth, height: HEIGHT });
      }).observe(el);
    }
  }

  document.querySelectorAll("[data-chart]").forEach(draw);
})();
