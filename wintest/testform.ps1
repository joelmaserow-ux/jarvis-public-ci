param([string]$Title, [string]$Out, [switch]$Password, [int]$Left = -1, [string]$HelpTitle = "")
Add-Type -AssemblyName System.Windows.Forms
$f = New-Object System.Windows.Forms.Form
$f.Text = $Title; $f.Width = 500; $f.Height = 300; $f.TopMost = $true; $f.StartPosition = 'CenterScreen'
if ($Left -ge 0) { $f.StartPosition = 'Manual'; $f.Left = $Left; $f.Top = 200 }
$t = New-Object System.Windows.Forms.TextBox
$t.Font = New-Object System.Drawing.Font('Segoe UI', 20); $t.Dock = 'Fill'; $t.Multiline = (-not $Password)
if ($Password) { $t.UseSystemPasswordChar = $true; $t.Dock = 'Top' }
$t.Add_TextChanged({ Set-Content -Path $Out -Value $t.Text -NoNewline })
$f.Controls.Add($t); $f.ActiveControl = $t
Set-Content -Path $Out -Value '' -NoNewline
if ($HelpTitle -ne "") {
  # F1 opens a small help window with a line of text (Suite E12).
  $f.KeyPreview = $true
  $f.Add_KeyDown({ param($s, $e)
    if ($e.KeyCode -eq 'F1') {
      $h = New-Object System.Windows.Forms.Form
      $h.Text = $HelpTitle; $h.Width = 420; $h.Height = 220; $h.TopMost = $true; $h.StartPosition = 'CenterScreen'
      $l = New-Object System.Windows.Forms.Label
      $l.Text = 'To make words bold press Ctrl+B. To save press Ctrl+S.'; $l.Dock = 'Fill'
      $h.Controls.Add($l); $h.Show(); $h.Activate()
      $e.Handled = $true
    } })
}
$f.Add_Shown({ $f.Activate(); $t.Focus() })
[void]$f.ShowDialog()
