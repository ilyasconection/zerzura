# Shows one question on the user's screen and writes the answer to OutputFile as JSON:
# { "result": "choice" | "text" | "closed" | "timeout", "choice": "...", "text": "..." }
param(
  [Parameter(Mandatory)][string]$InputFile,
  [Parameter(Mandatory)][string]$OutputFile,
  [int]$ParentPid = 0
)

$ErrorActionPreference = 'Stop'
$request = Get-Content -LiteralPath $InputFile -Raw -Encoding UTF8 | ConvertFrom-Json

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing -TypeDefinition @'
using System;
using System.Windows.Forms;
using System.Runtime.InteropServices;

public class AskWindow : Form {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] static extern bool ReleaseCapture();
  [DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr window, int message, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);

  protected override bool ShowWithoutActivation { get { return true; } }
  protected override CreateParams CreateParams {
    get { CreateParams p = base.CreateParams; p.ExStyle |= 0x00000008 | 0x00000080; return p; }
  }

  // The window has no title bar, so dragging any plain area moves it.
  public void DragBy(Control control) {
    control.MouseDown += delegate(object sender, MouseEventArgs e) {
      if (e.Button != MouseButtons.Left) return;
      ReleaseCapture();
      SendMessage(Handle, 0xA1, new IntPtr(2), IntPtr.Zero);
    };
  }

  // Also shows the window, in case the parent process asked for it to start hidden.
  public void KeepOnTop() { SetWindowPos(Handle, new IntPtr(-1), 0, 0, 0, 0, 0x0053); }
}
'@

[void][AskWindow]::SetProcessDPIAware()
$graphics = [System.Drawing.Graphics]::FromHwnd([IntPtr]::Zero)
$scale = $graphics.DpiX / 96
$graphics.Dispose()
function Px([double]$value) { [int][Math]::Round($value * $scale) }
function Color($r, $g, $b) { [System.Drawing.Color]::FromArgb($r, $g, $b) }

$pad = Px 16
$innerWidth = Px 440
$width = $innerWidth + 2 * $pad
$font = New-Object System.Drawing.Font('Segoe UI', 11)
$smallFont = New-Object System.Drawing.Font('Segoe UI', 9)
$grey = Color 95 95 95
$border = Color 190 190 190
$wrap = [System.Windows.Forms.TextFormatFlags]'WordBreak, NoPrefix'

function MeasureHeight($text, $maxWidth) {
  [System.Windows.Forms.TextRenderer]::MeasureText($text, $font, (New-Object System.Drawing.Size($maxWidth, 0)), $wrap).Height
}

function NewButton($text, $x, $y, $w, $h, [bool]$primary) {
  $button = New-Object System.Windows.Forms.Button
  $button.Text = $text
  $button.UseMnemonic = $false
  $button.Font = $font
  $button.FlatStyle = 'Flat'
  $button.Cursor = [System.Windows.Forms.Cursors]::Hand
  $button.SetBounds($x, $y, $w, $h)
  if ($primary) {
    $button.BackColor = Color 0 95 184
    $button.ForeColor = [System.Drawing.Color]::White
    $button.FlatAppearance.BorderSize = 0
  } else {
    $button.BackColor = Color 240 240 240
    $button.FlatAppearance.BorderColor = $border
  }
  $form.Controls.Add($button)
  $button
}

$form = New-Object AskWindow
$form.AutoScaleMode = 'None'
$form.FormBorderStyle = 'None'
$form.StartPosition = 'Manual'
$form.ShowInTaskbar = $false
$form.BackColor = [System.Drawing.Color]::White
$form.Text = $request.title

$script:answer = @{ result = 'closed' }
function Finish($value) { $script:answer = $value; $form.Close() }

$title = New-Object System.Windows.Forms.Label
$title.Text = $request.title
$title.Font = $smallFont
$title.ForeColor = $grey
$title.AutoSize = $true
$title.Location = New-Object System.Drawing.Point($pad, (Px 12))
$form.Controls.Add($title)

$close = NewButton ([string][char]0x00D7) ($width - (Px 38)) (Px 6) (Px 32) (Px 28) $false
$close.BackColor = [System.Drawing.Color]::White
$close.FlatAppearance.BorderSize = 0
$close.TabStop = $false
$close.Add_Click({ Finish @{ result = 'closed' } })
$form.CancelButton = $close

$question = New-Object System.Windows.Forms.Label
$question.Text = $request.question
$question.Font = $font
$question.UseMnemonic = $false
$question.SetBounds($pad, (Px 42), $innerWidth, ((MeasureHeight $request.question $innerWidth) + (Px 6)))
$form.Controls.Add($question)
$y = $question.Bottom + (Px 14)

$field = $null
if ($request.allowText) {
  $sendWidth = Px 90
  $field = New-Object System.Windows.Forms.TextBox
  $field.Font = $font
  $field.MaxLength = 500
  $field.AccessibleName = $request.question
  $field.SetBounds($pad, $y, ($innerWidth - $sendWidth - (Px 8)), 0)
  $form.Controls.Add($field)
  $send = NewButton $request.send ($pad + $innerWidth - $sendWidth) $y $sendWidth $field.Height $false
  $send.Add_Click({
    $typed = $field.Text.Trim()
    if ($typed) { Finish @{ result = 'text'; text = $typed } } else { [void]$field.Focus() }
  })
  $form.AcceptButton = $send
  $y = $field.Bottom + (Px 12)
}

$gap = Px 8
$choices = @($request.choices)
$buttonWidth = [int][Math]::Floor(($innerWidth - $gap * ($choices.Count - 1)) / $choices.Count)
$buttonHeight = Px 40
foreach ($choice in $choices) {
  $buttonHeight = [Math]::Max($buttonHeight, (MeasureHeight $choice ($buttonWidth - (Px 16))) + (Px 18))
}
for ($i = 0; $i -lt $choices.Count; $i++) {
  $button = NewButton $choices[$i] ($pad + $i * ($buttonWidth + $gap)) $y $buttonWidth $buttonHeight ($i -eq 0)
  $button.Add_Click({
    param($sender, $eventArgs)
    $value = @{ result = 'choice'; choice = $sender.Text }
    if ($field -and $field.Text.Trim()) { $value.text = $field.Text.Trim() }
    Finish $value
  })
}

$screen = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$form.ClientSize = New-Object System.Drawing.Size($width, ($y + $buttonHeight + $pad))
$form.Location = New-Object System.Drawing.Point(($screen.Left + [int](($screen.Width - $width) / 2)), ($screen.Top + (Px 48)))
$pen = New-Object System.Drawing.Pen($border)
$form.Add_Paint({
  param($sender, $eventArgs)
  $eventArgs.Graphics.DrawRectangle($pen, 0, 0, $sender.ClientSize.Width - 1, $sender.ClientSize.Height - 1)
})
$form.DragBy($form)
$form.DragBy($title)
$form.DragBy($question)

$deadline = (Get-Date).AddSeconds([int]$request.timeoutSeconds)
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 1000
$timer.Add_Tick({
  if ($ParentPid -gt 0 -and -not (Get-Process -Id $ParentPid -ErrorAction SilentlyContinue)) { Finish @{ result = 'closed' }; return }
  if ((Get-Date) -ge $deadline) { Finish @{ result = 'timeout' }; return }
  $form.KeepOnTop()
})

$script:speech = $null
$form.Add_Shown({
  $form.KeepOnTop()
  $timer.Start()
  if (-not $request.readAloud) { return }
  try {
    Add-Type -AssemblyName System.Speech
    $synthesizer = New-Object System.Speech.Synthesis.SpeechSynthesizer
    $language = (Get-UICulture).TwoLetterISOLanguageName
    $voice = $synthesizer.GetInstalledVoices() | Where-Object { $_.Enabled -and $_.VoiceInfo.Culture.TwoLetterISOLanguageName -eq $language } | Select-Object -First 1
    if ($voice) {
      $synthesizer.SelectVoice($voice.VoiceInfo.Name)
      [void]$synthesizer.SpeakAsync($request.question)
      $script:speech = $synthesizer
    }
  } catch { }
})

[System.Windows.Forms.Application]::Run($form)
$timer.Stop()
if ($script:speech) { $script:speech.SpeakAsyncCancelAll(); $script:speech.Dispose() }
$json = $script:answer | ConvertTo-Json -Compress
[System.IO.File]::WriteAllText($OutputFile, $json, (New-Object System.Text.UTF8Encoding($false)))
