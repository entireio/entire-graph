module Geo.Shapes (Shape(..), area) where

data Shape = Circle Double | Square { side :: Double }

area :: Shape -> Double
area (Circle r) = r * r
area (Square s) = s * s
