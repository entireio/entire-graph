(ns app.shapes)

(defprotocol Shape
  "Something with an area."
  (area [this] "The area.")
  (scale [this k]))

(defrecord Circle [r]
  Shape
  (area [this] (* r r))
  (scale [this k] (->Circle (* r k))))

(defn unit [] (->Circle 1))

(defn missing [] 0)
