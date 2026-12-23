Namespace Tasks
    Public Interface IWorker
        Function Process() As Integer
    End Interface

    Public Class Base
    End Class

    Public Class Worker
        Inherits Base
        Implements IWorker
        Public Property Count As Integer
        Public Sub Update(data As Item)
            Count = data.Id
        End Sub
        Public Function Process() As Integer Implements IWorker.Process
            Return Count
        End Function
    End Class

    Public Structure Item
        Public Property Id As Integer
    End Structure

    Public Enum State
        Ready
        Done
    End Enum
End Namespace
