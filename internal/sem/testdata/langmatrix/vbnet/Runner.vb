Imports Tasks
Imports Interop

Public Module Runner
    Public Sub Run()
        Dim job As New Worker()
        Logger.Write(job.Process())
    End Sub
End Module
