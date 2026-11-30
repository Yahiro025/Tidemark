param([string]$Dir)

# Dimensions, size, non-black ratio, and the pill's top-only corner profile.
Add-Type -AssemblyName System.Drawing

Get-ChildItem $Dir -Filter *.png | Sort-Object Name | ForEach-Object {
    $bmp = [System.Drawing.Bitmap]::new($_.FullName)
    $nonblack = 0
    $total = 0
    for ($y = 0; $y -lt $bmp.Height; $y += 4) {
        for ($x = 0; $x -lt $bmp.Width; $x += 4) {
            $c = $bmp.GetPixel($x, $y)
            $total++
            if ($c.R -gt 8 -or $c.G -gt 8 -or $c.B -gt 8) { $nonblack++ }
        }
    }
    $ratio = [math]::Round(100.0 * $nonblack / $total, 2)
    "$($_.Name)=$($bmp.Width)x$($bmp.Height) non_black=${ratio}% bytes=$($_.Length)"

    if ($_.Name -eq 'pill-100.png') {
        # Rows 5..36: the left edge must move right near the top (rounded) and
        # return to the pill's left edge below the radius (square bottom).
        foreach ($yy in 5, 8, 12, 18, 26, 30, 36) {
            $line = @()
            for ($xx = 8; $xx -lt 48; $xx++) {
                $c = $bmp.GetPixel($xx, $yy)
                $line += $(if ($c.R -gt 2 -or $c.G -gt 2 -or $c.B -gt 2) { '#' } else { '.' })
            }
            "pill_row_$yy=$($line -join '')"
        }
    }
    $bmp.Dispose()
}
