cask "cadence" do
  version "0.3.0"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"

  url "https://github.com/happypeepo/Cadence/releases/download/v#{version}/Cadence_#{version}_aarch64.dmg"
  name "Cadence"
  desc "100% local offline voice dictation, Draw screen annotation, and meeting Notetaker"
  homepage "https://heycadence.xyz"

  depends_on arch: :arm64
  depends_on macos: ">= :ventura"

  app "Cadence.app"
  binary "#{appdir}/Cadence.app/Contents/MacOS/cadence-desktop", target: "cadence"

  zap trash: [
    "~/Library/Application Support/dev.cadence.desktop",
  ]
end
