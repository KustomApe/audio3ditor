cask "audio3ditor" do
  url "https://github.com/KustomApe/audio3ditor/releases/download/v#{version}/Audio3ditor-macos-arm64.zip"
  name "Audio3ditor"
  desc "Audio editor and digital audio workstation"
  homepage "https://github.com/KustomApe/audio3ditor"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on arch: :arm64
  depends_on macos: :ventura

  app "Audio3ditor.app"

  zap trash: [
    "~/Library/Application Support/Audio3ditor",
    "~/Library/Preferences/com.ask35.audio3ditor.plist",
    "~/Library/Saved Application State/com.ask35.audio3ditor.savedState",
  ]
end
