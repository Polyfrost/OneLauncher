# frozen_string_literal: true

cask "oneclient" do
  arch arm: "aarch64", intel: "x64"

  version "2.14.1"
  sha256 arm:   "ab10f6a864da9fb061688408d5a732fa996e39969052d49f0f05634b123728c4",
         intel: "b5eaf17f4b86d711454da107aed97f8580eaa7369da1a1f4f77abc73dd71cab9"

  url "https://github.com/Polyfrost/OneLauncher/releases/download/oneclient-#{version}/OneClient_#{version}_#{arch}.dmg"
  name "OneClient"
  desc "Open-source Minecraft launcher"
  homepage "https://polyfrost.org/projects/oneclient"

  auto_updates true
  depends_on :macos

  app "OneClient.app"

  uninstall quit:   "org.polyfrost.OneClient",
            signal: [["TERM", "org.polyfrost.OneClient"]]

  zap trash: [
    "~/Library/Application Support/Polyfrost/OneClient",
    "~/Library/Preferences/org.polyfrost.OneClient.plist",
  ]
end
