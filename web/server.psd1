@{
    # Pode defaults to a 30-second limit per HTTP request. On Server 2008 R2 some
    # DISM / WMI / Windows Update queries take longer and the page would return 408.
    # Raise it to 300 seconds. Keep this file ASCII-only: PowerShell 5.1 reads a
    # BOM-less data file as ANSI.
    Server = @{
        Request = @{
            Timeout  = 300
            BodySize = 104857600
        }
        ReceiveTimeout = 100
    }
}
