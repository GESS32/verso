class VersoDeck < Formula
  desc "Menu bar app for Verso Station: start AI tools, watch jobs, open results"
  homepage "https://github.com/GESS32/verso"
  url "https://github.com/GESS32/verso/archive/refs/tags/deck-v@VERSION@.tar.gz"
  sha256 "@SHA256@"
  license "MPL-2.0"

  depends_on macos: :ventura

  # Built here, so the app gets no quarantine and opens without a question. Only the Command Line Tools are needed.
  def install
    system "apps/deck/macos/build-app.sh", "--out", prefix
    (bin/"verso-deck").write <<~SH
      #!/bin/bash
      exec /usr/bin/open "#{opt_prefix}/Verso Deck.app"
    SH
    # coding agents on the station's model: one script of the app under three names
    %w[claude pi opencode].each do |agent|
      bin.install_symlink prefix/"Verso Deck.app/Contents/Resources/verso-agent.py" => "verso-#{agent}"
    end
  end

  def caveats
    <<~EOS
      Start Verso Deck, it appears in the menu bar:
        verso-deck
      After an upgrade quit it from its menu and start it again.

      To have it among the applications as well:
        ln -sfn "#{opt_prefix}/Verso Deck.app" ~/Applications/
    EOS
  end

  test do
    app = prefix/"Verso Deck.app"
    print_version = "/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString'"
    assert_equal version.to_s, shell_output("#{print_version} '#{app}/Contents/Info.plist'").chomp
    system "/usr/bin/codesign", "--verify", "--strict", app
    refute_match "com.apple.quarantine", shell_output("/usr/bin/xattr -r '#{app}'")
    %w[claude pi opencode].each { |agent| assert_predicate bin/"verso-#{agent}", :executable? }
  end
end
