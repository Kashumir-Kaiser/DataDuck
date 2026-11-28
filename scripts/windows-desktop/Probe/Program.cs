// Only connect to the loopback Analysis Services engine started for the synthetic Desktop project.
using Microsoft.AnalysisServices.AdomdClient;
using Microsoft.AnalysisServices.Tabular;

if (args.Length != 2 || !int.TryParse(args[0], out var port) || port < 1 || port > 65535
    || (args[1] != "refresh" && args[1] != "verify"))
    throw new ArgumentException("Pass <Desktop engine port> and refresh or verify.");
string address = $"Data Source=localhost:{port};Connect Timeout=10";
using var server = new Server();
server.Connect(address);
var db = server.Databases.Cast<Database>().Single(d => d.Model?.Expressions.Find("DataDuckSnapshotFolder") != null);
var model = db.Model;
var fact = model.Tables.Single(t => t.Columns.Find("Selling_Price") != null && t.Columns.Find("Make") != null);
if (args[1] == "refresh")
{
    model.RequestRefresh(RefreshType.Full);
    model.SaveChanges();
    if (!fact.Measures.Contains("Desktop acceptance rows"))
    {
        fact.Measures.Add(new Microsoft.AnalysisServices.Tabular.Measure { Name = "Desktop acceptance rows", Expression = $"COUNTROWS('{fact.Name.Replace("'", "''")}')" });
        model.SaveChanges();
    }
}
using var connection = new AdomdConnection(address + ";Initial Catalog=" + db.ID);
connection.Open();
if (args[1] == "verify")
{
    if (!fact.Measures.Contains("Desktop acceptance rows"))
        throw new InvalidDataException("Desktop did not persist the custom measure.");
    using var count = connection.CreateCommand();
    count.CommandText = "EVALUATE ROW(\"Records\",[Desktop acceptance rows])";
    bool cached;
    using (var rows = count.ExecuteReader())
        cached = rows.Read() && rows[0] != DBNull.Value && Convert.ToInt32(rows[0]) > 0;
    if (cached) Console.WriteLine("The reopened project retained its imported rows.");
    else
    {
        Console.WriteLine("The reopened project retained the edited measure and requires a data refresh.");
        model.RequestRefresh(RefreshType.Full);
        model.SaveChanges();
    }
}
using var command = connection.CreateCommand();
string table = "'" + fact.Name.Replace("'", "''") + "'";
var avg = fact.Measures.First(m => m.Expression.TrimStart().StartsWith("AVERAGE(", StringComparison.OrdinalIgnoreCase)
                                && m.Expression.Contains("[Selling_Price]"));
string price = "[" + avg.Name.Replace("]", "]]") + "]";
// Exercise the generated dimension-to-fact relationship used for cross-filtering.
var maker = model.Relationships.OfType<SingleColumnRelationship>().Where(r => r.FromTable == fact)
    .Select(r => "'" + r.ToTable.Name.Replace("'", "''") + "'")
    .First(d => {
        using var check = connection.CreateCommand();
        check.CommandText = $"EVALUATE FILTER(VALUES({d}[Label]), {d}[Label]=\"Ford\")";
        using var result = check.ExecuteReader();
        return result.Read();
    });
command.CommandText = $"EVALUATE ROW(\"Total\",[Desktop acceptance rows],\"Ford\",CALCULATE(COUNTROWS({table}),{maker}[Label]=\"Ford\"),\"FordMean\",CALCULATE({price},{maker}[Label]=\"Ford\"))";
using var reader = command.ExecuteReader();
if (!reader.Read() || Convert.ToInt32(reader[0]) != 16 || Convert.ToInt32(reader[1]) != 8 || Convert.ToDecimal(reader[2]) != 170m)
    throw new InvalidDataException("The refreshed Desktop model returned incorrect counts or average selling price.");
Console.WriteLine("Desktop's live engine returned 16 rows, 8 Ford rows and average Ford price 170.");
