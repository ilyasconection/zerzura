# Small always-on-top stop button in the bottom right corner of the screen.
# Exits with code 10 when it is clicked or when its hotkey is pressed, and prints
# "ready" once it is on the screen.
param(
  [string]$Label = 'Stop',
  [int]$ParentPid = 0
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing -TypeDefinition @'
using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;
using System.Windows.Forms;

public class StopButton : Form {
  const int Clicked = 10;
  const int HotkeyMessage = 0x0312;

  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] static extern bool RegisterHotKey(IntPtr window, int id, uint modifiers, uint key);
  [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);

  readonly float scale;
  readonly Timer timer = new Timer();
  readonly ToolTip tip = new ToolTip();
  bool hover;

  public StopButton(string label, int parentPid) {
    using (Graphics g = Graphics.FromHwnd(IntPtr.Zero)) scale = g.DpiX / 96f;
    int size = (int)(26 * scale);
    int margin = (int)(10 * scale);
    Rectangle area = Screen.PrimaryScreen.WorkingArea;
    AutoScaleMode = AutoScaleMode.None;
    FormBorderStyle = FormBorderStyle.None;
    StartPosition = FormStartPosition.Manual;
    ShowInTaskbar = false;
    DoubleBuffered = true;
    Text = label;
    AccessibleName = label;
    Cursor = Cursors.Hand;
    BackColor = Color.FromArgb(32, 32, 32);
    Opacity = 0.45;
    Bounds = new Rectangle(area.Right - size - margin, area.Bottom - size - margin, size, size);
    using (GraphicsPath circle = new GraphicsPath()) {
      circle.AddEllipse(0, 0, size, size);
      Region = new Region(circle);
    }
    tip.InitialDelay = 200;
    tip.SetToolTip(this, label);
    timer.Interval = 1000;
    timer.Tick += delegate {
      if (parentPid > 0 && !IsRunning(parentPid)) { Environment.Exit(0); }
      KeepOnTop();
    };
  }

  static bool IsRunning(int pid) {
    try { using (Process p = Process.GetProcessById(pid)) return !p.HasExited; }
    catch (ArgumentException) { return false; }
  }

  // Never takes focus, so typing in the app underneath is not interrupted.
  protected override bool ShowWithoutActivation { get { return true; } }
  protected override CreateParams CreateParams {
    get {
      CreateParams p = base.CreateParams;
      p.ExStyle |= 0x08000000 | 0x00000008 | 0x00000080;
      return p;
    }
  }

  // Also shows the window, in case the parent process asked for it to start hidden.
  void KeepOnTop() { SetWindowPos(Handle, new IntPtr(-1), 0, 0, 0, 0, 0x0053); }

  protected override void OnShown(EventArgs e) {
    base.OnShown(e);
    // Some graphics drivers already own Ctrl+Alt+F12, so fall back to F11.
    foreach (Keys key in new Keys[] { Keys.F12, Keys.F11 }) {
      if (!RegisterHotKey(Handle, 1, 0x0001 | 0x0002 | 0x4000, (uint)key)) continue;
      tip.SetToolTip(this, Text + " (Ctrl+Alt+" + key + ")");
      break;
    }
    KeepOnTop();
    timer.Start();
    Console.Out.WriteLine("ready");
    Console.Out.Flush();
  }

  protected override void OnMouseEnter(EventArgs e) { SetHover(true); base.OnMouseEnter(e); }
  protected override void OnMouseLeave(EventArgs e) { SetHover(false); base.OnMouseLeave(e); }

  void SetHover(bool value) {
    hover = value;
    Opacity = hover ? 1.0 : 0.45;
    BackColor = hover ? Color.FromArgb(200, 40, 40) : Color.FromArgb(32, 32, 32);
  }

  protected override void OnPaint(PaintEventArgs e) {
    int side = (int)(9 * scale);
    e.Graphics.FillRectangle(Brushes.White, (ClientSize.Width - side) / 2, (ClientSize.Height - side) / 2, side, side);
  }

  protected override void OnMouseDown(MouseEventArgs e) {
    if (e.Button == MouseButtons.Left) Environment.Exit(Clicked);
  }

  protected override void WndProc(ref Message m) {
    if (m.Msg == HotkeyMessage) Environment.Exit(Clicked);
    base.WndProc(ref m);
  }
}
'@

[void][StopButton]::SetProcessDPIAware()
[System.Windows.Forms.Application]::Run((New-Object StopButton($Label, $ParentPid)))
