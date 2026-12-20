param([string]$Title, [string]$Out)
# A stand-in for "another app": it writes down every Ctrl+D it receives (so a test can prove Jarvis did not steal it).
Add-Type -AssemblyName System.Windows.Forms
$f = New-Object System.Windows.Forms.Form
$f.Text = $Title; $f.Width = 500; $f.Height = 300; $f.TopMost = $true; $f.StartPosition = 'Manual'; $f.Left = 60; $f.Top = 200
$f.KeyPreview = $true
$f.Add_KeyDown({ param($s, $e) if ($e.Control -and $e.KeyCode -eq 'D') { Add-Content -Path $Out -Value 'ctrl+d' }; if ($e.KeyCode -eq 'Escape') { Add-Content -Path $Out -Value 'esc' } })
Set-Content -Path $Out -Value ''
$f.Add_Shown({ $f.Activate() })
[void]$f.ShowDialog()
