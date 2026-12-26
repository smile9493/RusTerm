const base = require("./package.json").build;

const targetOs = process.env.RUS_TERM_TARGET_OS || process.platform;
const isWin = targetOs === "win32";
const engineFileName = process.env.RUS_TERM_ENGINE_FILE || (isWin ? "rus-term-engine.exe" : "rus-term-engine");

module.exports = {
  ...base,
  extraResources: [
    {
      from: `../dist/${engineFileName}`,
      to: isWin ? "rus-term-engine.exe" : "rus-term-engine",
    },
  ],
  // macOS 仅预留配置：等有 Mac runner 后再启用 target 与签名/公证
  mac: {
    ...base.mac,
    // icon: "build/icon.icns",
    target: [],
  },
};
